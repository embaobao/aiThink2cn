// tcn.app 的壳:菜单栏应用(不出 Dock 图标),把管理界面装进一个窗口,并当网关与页面注入 daemon 的父进程。
// 构建见 scripts/build_app.py;终端里等价的起停是 start.sh。生命周期镜像 yetone/magpie(internal/gui/app.go):
//   * 手动打开(Finder / open)→ 网关健康后出一次窗口;登录项启动 → 只出菜单栏图标,窗口留给第一次点击
//   * 已有同 bundle id 的实例在跑 → 激活它、自己退出
// 只用 AppKit + WKWebView:定时器跑在主 run loop 上,URLSession 的回调切回主队列。
import AppKit
import Darwin
import ServiceManagement
import WebKit

let fm = FileManager.default
let env = ProcessInfo.processInfo.environment

// ---- 数据目录:TCN_CONFIG 的父目录;没设就是 ~/Library/Application Support/tcn ----
func absoluteURL(_ path: String) -> URL {
    let p = (path as NSString).expandingTildeInPath
    return p.hasPrefix("/") ? URL(fileURLWithPath: p) : URL(fileURLWithPath: p, relativeTo: URL(fileURLWithPath: fm.currentDirectoryPath))
}
let config: URL = env["TCN_CONFIG"].map(absoluteURL)
    ?? fm.homeDirectoryForCurrentUser.appendingPathComponent("Library/Application Support/tcn/config.json5")
let home = config.deletingLastPathComponent()
for dir in [home] + ["plugins", "data", "records", "logs"].map({ home.appendingPathComponent($0) }) {
    try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
}

// 与 start.sh 同一条规则:配置文件里第一个 `port: <数字>`,没有就 18080(配置是 JSON5,不解析)
let port: Int = {
    let text = (try? String(contentsOf: config, encoding: .utf8)) ?? ""
    guard let r = text.range(of: #"\bport\s*:\s*(\d+)"#, options: .regularExpression) else { return 18080 }
    return Int(text[r].filter(\.isNumber)) ?? 18080
}()
let gatewayURL = URL(string: "http://127.0.0.1:\(port)")!

// 子进程日志与 app.log 都是追加写:O_APPEND 让连续两次启动写的日志首尾相接
func appendHandle(_ url: URL) -> FileHandle? {
    let fd = open(url.path, O_WRONLY | O_CREAT | O_APPEND, 0o644)
    return fd < 0 ? nil : FileHandle(fileDescriptor: fd, closeOnDealloc: true)
}
let appLog = home.appendingPathComponent("logs/app.log")
func logEvent(_ event: String) {
    let line = "\(ISO8601DateFormatter().string(from: Date())) \(event)"
    print(line)
    if let h = appendHandle(appLog), let data = (line + "\n").data(using: .utf8) { try? h.write(contentsOf: data) }
}

final class App: NSObject, NSApplicationDelegate, NSWindowDelegate, WKNavigationDelegate {
    let bundle = Bundle.main
    lazy var gatewayBin = bundle.bundleURL.appendingPathComponent("Contents/MacOS/tcn-gateway")
    lazy var daemonJS = bundle.resourceURL?.appendingPathComponent("orca-injector/daemon.js")
    var gateway: Process?, daemon: Process?
    var gatewayRunning = false, gatewayExit: Int32?, daemonRunning = false
    var healthy = false, needsReload = true
    var window: NSWindow?, web: WKWebView?
    var pendingReveal = false  // 第一次打开:窗口已建、页面在加载,等 didFinish 再显示
    let trayOnly = Array(CommandLine.arguments.dropFirst()) == ["tray"]
    var decideWindowOnLaunch = false
    lazy var statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
    let menu = NSMenu()
    var statusLine: NSMenuItem!, openItems: [NSMenuItem] = [], restartItem: NSMenuItem!, loginItem: NSMenuItem!
    lazy var timer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in self?.tick() }

    var statusText: String {
        if !fm.isExecutableFile(atPath: gatewayBin.path) { return "未安装" }
        if gatewayRunning { return healthy ? "运行中 · :\(port)" : "启动中…" }
        if healthy { return "运行中 · 由别处启动" }
        return gatewayExit.map { "已停止 · 网关退出(\($0))" } ?? "已停止"
    }

    // ---- 生命周期 ----

    // 出不出窗口镜像 magpie:手动打开出窗口,登录项启动只出图标(internal/gui/app.go 的 showMain / plainOpenInTray)。
    // magpie 的登录项是 launch agent 以 `tray` 参数拉起它的(internal/autostart/autostart_darwin.go),所以它看参数就行;
    // 这里的登录项是 SMAppService.mainApp,拉起时不带参数、也不激活应用(实测 open 拉起的 LSUIElement 应用也不会被激活),
    // 只能看环境:登录项开着,且本进程是登录后(Dock 进程启动后)2 分钟内由 launchd(ppid 1)拉起的,就当是登录项启动。
    // 终端 / 检查脚本直接执行时 ppid 不是 1,一律按手动打开算。
    var launchedAtLogin: Bool {
        guard getppid() == 1, SMAppService.mainApp.status == .enabled,
              let dock = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.dock").first?.launchDate else { return false }
        return Date().timeIntervalSince(dock) < 120
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let others = NSRunningApplication.runningApplications(withBundleIdentifier: bundle.bundleIdentifier ?? "")
            .filter { $0.processIdentifier != getpid() }
        if let other = others.first {
            logEvent("app.duplicate pid=\(other.processIdentifier)")
            other.activate(options: [.activateIgnoringOtherApps])
            exit(0)
        }
        buildMenus()
        seedPlugins()
        let loginLaunch = trayOnly || launchedAtLogin
        logEvent("app.start login_launch=\(loginLaunch ? 1 : 0) port=\(port)")
        decideWindowOnLaunch = !loginLaunch
        startGateway()
        startDaemon()
        timer.fire()   // 先探一次,不等第一个 2 s
        refresh()
        if !fm.isExecutableFile(atPath: gatewayBin.path) {
            logEvent("error gateway_missing")
            alert("网关程序缺失:\(gatewayBin.path)\n请重新安装 tcn。")
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        terminateAll()
        logEvent("app.stop")
    }

    // 已在运行的实例被激活(LaunchServices 的 reopen):把窗口拿出来
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        showWindow()
        return true
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    // ---- 子进程 ----

    func seedPlugins() {
        guard let src = bundle.resourceURL?.appendingPathComponent("plugins"),
              let dirs = try? fm.contentsOfDirectory(at: src, includingPropertiesForKeys: nil) else { return }
        for dir in dirs {
            let dst = home.appendingPathComponent("plugins").appendingPathComponent(dir.lastPathComponent)
            // 只补缺的:home 里已有清单(用户改过)就不动
            guard !fm.fileExists(atPath: dst.appendingPathComponent("tcn-plugin.json5").path) else { continue }
            try? fm.removeItem(at: dst)
            do { try fm.copyItem(at: dir, to: dst) } catch { logEvent("error plugins_seed \(error)") }
        }
    }

    func startGateway() {
        guard fm.isExecutableFile(atPath: gatewayBin.path) else { return }
        // 首次启动没有 config.json5:网关能用内置默认值跑,但管理界面的「改了即保存」要逐行改写这个文件,
        // 文件不存在就 400「config file not found」—— 所以先用 --write-defaults 生成带注释的完整默认配置
        // (它不覆盖已有文件,幂等)。生成失败不拦启动,只记日志:网关照样能用默认值跑,只是设置页存不了。
        if !fm.fileExists(atPath: config.path) {
            let w = Process()
            w.executableURL = gatewayBin
            w.currentDirectoryURL = home
            w.arguments = ["--write-defaults", config.path]
            try? fm.createDirectory(at: config.deletingLastPathComponent(), withIntermediateDirectories: true)
            do { try w.run(); w.waitUntilExit() } catch { logEvent("error config_seed \(error)") }
            logEvent("config.seed exit=\(w.terminationStatus) exists=\(fm.fileExists(atPath: config.path))")
        }
        let p = Process()
        p.executableURL = gatewayBin
        p.currentDirectoryURL = home
        var e = env
        e["TCN_CONFIG"] = config.path
        p.environment = e
        p.standardOutput = appendHandle(home.appendingPathComponent("logs/gateway.log"))
        p.standardError = p.standardOutput
        p.terminationHandler = { [weak self] p in
            guard let self else { return }
            self.gatewayRunning = false   // 这里在后台队列上:主线程可能正阻塞在等待里,标志必须立刻落地
            self.gatewayExit = p.terminationStatus
            let how = p.terminationReason == .uncaughtSignal ? "signal=\(p.terminationStatus)" : "code=\(p.terminationStatus)"
            DispatchQueue.main.async { logEvent("gateway.exit \(how)"); self.refresh() }
        }
        do {
            try p.run()
        } catch {
            logEvent("error gateway_start \(error)")
            alert("网关启动失败:\(error)")
            return
        }
        gateway = p
        gatewayRunning = true
        gatewayExit = nil
        healthy = false
        needsReload = true
        logEvent("gateway.start pid=\(p.processIdentifier)")
    }

    // daemon 要 node(Finder 拉起的应用不继承 shell 的 PATH),所以经登录 shell 起;exec 让 node 顶替 shell,pid 就是 node 的
    func startDaemon() {
        guard let js = daemonJS, fm.fileExists(atPath: js.path) else { return }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: env["SHELL"] ?? "/bin/zsh")
        p.arguments = ["-lc", "exec node \"\(js.path)\""]
        p.currentDirectoryURL = js.deletingLastPathComponent()
        var e = env
        e["TCN_GATEWAY_URL"] = "http://127.0.0.1:\(port)"
        p.environment = e
        p.standardOutput = appendHandle(home.appendingPathComponent("logs/daemon.out.log"))
        p.standardError = p.standardOutput
        p.terminationHandler = { [weak self] p in
            guard let self else { return }
            self.daemonRunning = false
            let how = p.terminationReason == .uncaughtSignal ? "signal=\(p.terminationStatus)" : "code=\(p.terminationStatus)"
            DispatchQueue.main.async { logEvent("daemon.exit \(how)") }
        }
        do {
            try p.run()
        } catch {
            logEvent("error daemon_start \(error)")
            return
        }
        daemon = p
        daemonRunning = true
        logEvent("daemon.start pid=\(p.processIdentifier)")
    }

    // SIGTERM → 最多等 3 s → SIGKILL。running 闭包读的是 terminationHandler 落地的标志,不依赖主 run loop
    func terminate(_ procs: [(Process, () -> Bool)]) {
        let alive = procs.filter { $0.1() }
        alive.forEach { $0.0.terminate() }
        let deadline = Date().addingTimeInterval(3)
        while Date() < deadline && alive.contains(where: { $0.1() }) { Thread.sleep(forTimeInterval: 0.05) }
        alive.filter { $0.1() }.forEach { kill($0.0.processIdentifier, SIGKILL) }
    }
    func terminateAll() {
        var procs: [(Process, () -> Bool)] = []
        if let p = gateway { procs.append((p, { self.gatewayRunning })) }
        if let p = daemon { procs.append((p, { self.daemonRunning })) }
        terminate(procs)
    }

    // ---- 给网关看的状态(app.json) ----
    var lastAppState: String?

    /// 设置页的「MCP 与应用」靠它:`gatewayPid` 是本 app 带起来的那个网关,网关拿它和自己的 pid 对上才算「受管」;
    /// `launchAtLogin` 是登录项的真实状态。内容没变就不写(每 2 秒刷一次)。
    func writeAppStateIfChanged() {
        let gwPid = gatewayRunning ? Int(gateway?.processIdentifier ?? 0) : 0
        let state: [String: Any] = [
            "pid": Int(ProcessInfo.processInfo.processIdentifier),
            "gatewayPid": gwPid,
            "launchAtLogin": SMAppService.mainApp.status == .enabled,
            "supported": true,
            "app": bundle.infoDictionary?["CFBundleShortVersionString"] as? String ?? "",
            "bundle": bundle.bundlePath,
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: state, options: [.sortedKeys]),
              let text = String(data: data, encoding: .utf8), text != lastAppState else { return }
        do {
            try data.write(to: home.appendingPathComponent("app.json"), options: .atomic)
            lastAppState = text
        } catch { logEvent("error app_state \(error)") }
    }

    // ---- 健康探测与状态 ----

    // 设置页的「开机启动」:网关写 app.request(见 http.rs 的 app_patch),这里应用掉 —— 只有本进程能调 SMAppService
    func applyAppRequest() {
        let url = home.appendingPathComponent("app.request")
        guard let data = try? Data(contentsOf: url),
              let req = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return }
        defer { try? fm.removeItem(at: url); writeAppStateIfChanged() }
        guard let want = req["launchAtLogin"] as? Bool else { logEvent("app.request.ignored \(req)"); return }
        setLoginItem(want, from: "settings")
    }

    func tick() {
        applyAppRequest()
        var req = URLRequest(url: gatewayURL.appendingPathComponent("healthz"))
        req.timeoutInterval = 1
        URLSession.shared.dataTask(with: req) { _, resp, _ in
            DispatchQueue.main.async {
                self.healthy = (resp as? HTTPURLResponse)?.statusCode == 200
                self.refresh()
            }
        }.resume()
    }

    func refresh() {
        statusLine.title = statusText
        statusItem.button?.image = symbol(healthy ? "character.bubble" : "exclamationmark.bubble")
        openItems.forEach { $0.isEnabled = healthy }
        restartItem.title = gatewayRunning ? "重启网关" : "启动网关"
        restartItem.isEnabled = gatewayRunning || !healthy
        loginItem.state = SMAppService.mainApp.status == .enabled ? .on : .off
        writeAppStateIfChanged()
        if healthy && needsReload {
            needsReload = false
            web?.load(URLRequest(url: gatewayURL.appendingPathComponent("ui")))
        }
        if healthy && decideWindowOnLaunch {
            decideWindowOnLaunch = false
            showWindow()
        }
    }

    func symbol(_ name: String) -> NSImage? {
        let image = NSImage(systemSymbolName: name, accessibilityDescription: "tcn")
        image?.isTemplate = true
        return image
    }

    // ---- 菜单与窗口 ----

    func buildMenus() {
        menu.autoenablesItems = false
        statusLine = menu.addItem(withTitle: "", action: nil, keyEquivalent: "")
        statusLine.isEnabled = false
        openItems = [menu.addItem(withTitle: "打开管理界面", action: #selector(openUI), keyEquivalent: "o")]
        openItems[0].keyEquivalentModifierMask = [.command]
        restartItem = menu.addItem(withTitle: "重启网关", action: #selector(restartGateway), keyEquivalent: "")
        menu.addItem(withTitle: "打开日志", action: #selector(openLogs), keyEquivalent: "")
        menu.addItem(withTitle: "打开数据目录", action: #selector(openHome), keyEquivalent: "")
        menu.addItem(.separator())
        loginItem = menu.addItem(withTitle: "登录时启动", action: #selector(toggleLoginItem), keyEquivalent: "")
        menu.addItem(withTitle: "退出", action: #selector(quit), keyEquivalent: "q").keyEquivalentModifierMask = [.command]
        statusItem.menu = menu

        // 主菜单栏:窗口有焦点时 ⌘O / ⌘Q 也能用(菜单栏图标自己的快捷键只在它的菜单打开时生效)
        let main = NSMenu()
        let appMenu = NSMenu(title: "tcn")
        appMenu.addItem(withTitle: "退出 tcn", action: #selector(quit), keyEquivalent: "q").keyEquivalentModifierMask = [.command]
        main.addItem(withTitle: "tcn", action: nil, keyEquivalent: "").submenu = appMenu
        let winMenu = NSMenu(title: "窗口")
        openItems.append(winMenu.addItem(withTitle: "打开管理界面", action: #selector(openUI), keyEquivalent: "o"))
        openItems.last?.keyEquivalentModifierMask = [.command]
        main.addItem(withTitle: "窗口", action: nil, keyEquivalent: "").submenu = winMenu
        NSApp.mainMenu = main
    }

    func makeWindow() {
        let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1180, height: 760),
                         styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
        w.title = "tcn"
        w.minSize = NSSize(width: 900, height: 560)
        w.isReleasedWhenClosed = false
        w.delegate = self
        w.center()
        let view = WKWebView(frame: w.contentView!.bounds)
        view.autoresizingMask = [.width, .height]
        // 界面是网关的 /ui:加载成功、失败都记一行进 app.log。没有这两行的话,窗口白屏时无从判断是网关没应答
        // 还是页面脚本自己挂了;Safari 的「开发」菜单能看到控制台(isInspectable)。
        view.navigationDelegate = self
        if #available(macOS 13.3, *) { view.isInspectable = true }
        w.contentView!.addSubview(view)
        window = w
        web = view
        view.load(URLRequest(url: gatewayURL.appendingPathComponent("ui")))
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        logEvent("ui.loaded url=\(webView.url?.path ?? "?")")
        // 加载完不等于画出来了:页面脚本若在启动时抛错,窗口照样是白的。把 DOM 的真实状态记下来,
        // 并把之后没被接住的脚本错误也记进日志——白屏时靠这几行判断是网关、资源还是脚本的问题。
        webView.evaluateJavaScript("document.body ? JSON.stringify({title: document.title, views: document.querySelectorAll('.view, main, section').length, text: (document.body.innerText || '').replace(/\\s+/g, ' ').slice(0, 160)}) : '{\"body\": null}'") { result, error in
            logEvent("ui.dom \(error.map { "error=\($0.localizedDescription)" } ?? (result as? String ?? "?"))")
        }
        if pendingReveal {
            pendingReveal = false
            revealWindow()
        }
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        logEvent("ui.failed phase=navigation error=\(error.localizedDescription)")
        failReveal(error.localizedDescription)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        logEvent("ui.failed phase=provisional error=\(error.localizedDescription)")
        failReveal(error.localizedDescription)
    }

    // 第一次打开就加载失败:不摆一个空窗口出来,把原因直接告诉用户
    func failReveal(_ reason: String) {
        guard pendingReveal else { return }
        pendingReveal = false
        alert("管理界面没能加载:\(reason)\n\n网关地址:\(gatewayURL.absoluteString)\n日志:数据目录下的 logs/app.log")
    }

    func showWindow() {
        logEvent("window.show")
        if window == nil {
            // 第一次打开:先把窗口建好、开始加载,但等页面画出来再摆到前面。
            // 先开窗再加载的话,头一秒用户看到的是一整块白屏。
            makeWindow()
            pendingReveal = true
            return
        }
        revealWindow()
    }

    func revealWindow() {
        window?.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    // 关窗只是藏起来:菜单栏图标与两个子进程继续跑
    func windowShouldClose(_ sender: NSWindow) -> Bool {
        sender.orderOut(nil)
        return false
    }

    func alert(_ text: String) {
        NSApp.activate(ignoringOtherApps: true)
        let a = NSAlert()
        a.messageText = text
        a.runModal()
    }

    // ---- 菜单动作 ----

    @objc func openUI() { if healthy { showWindow() } }

    @objc func restartGateway() {
        if gatewayRunning {
            terminate([(gateway!, { self.gatewayRunning })])
        } else if healthy { return }
        startGateway()
        timer.fire()
    }

    @objc func openLogs() { NSWorkspace.shared.activateFileViewerSelecting([home.appendingPathComponent("logs")]) }
    @objc func openHome() { NSWorkspace.shared.open(home) }

    @objc func toggleLoginItem() { setLoginItem(SMAppService.mainApp.status != .enabled, from: "menu") }

    /// 登录项的真身:菜单里的开关和设置页的开关都走这里。
    func setLoginItem(_ on: Bool, from source: String) {
        let service = SMAppService.mainApp
        do {
            if on {
                try service.register()
                logEvent("login_item.enabled from=\(source)")
            } else {
                try service.unregister()
                logEvent("login_item.disabled from=\(source)")
            }
        } catch {
            logEvent("error login_item from=\(source) \(error)")
            alert("设置登录项失败:\(error)")
        }
        writeAppStateIfChanged()
        if service.status == .requiresApproval {
            SMAppService.openSystemSettingsLoginItems()
            alert("需要在「系统设置 › 通用 › 登录项与扩展」里允许 tcn,登录时才会自动启动。")
        }
        refresh()
    }

    @objc func quit() { NSApp.terminate(nil) }
}

// 终端 / 检查脚本用 SIGTERM 结束我们:默认动作会直接杀掉进程、子进程成孤儿,所以转成正常退出
let app = App()
signal(SIGTERM, SIG_IGN)
let term = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .main)
term.setEventHandler { app.quit() }
term.resume()
NSApplication.shared.delegate = app
NSApplication.shared.run()
