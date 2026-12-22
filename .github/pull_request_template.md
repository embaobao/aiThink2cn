## 变更说明

<!-- 改了什么、为什么。几句话说清。 -->

## 验证

<!-- 跑了哪些检查、结果是什么。贴真实输出,不要写「已测试」。 -->

- [ ] `checks/all.sh` → `ALL CHECKS PASSED`
- [ ] 改了 `crates/tcn-gateway`:`cargo test --workspace` 通过(`cargo fmt` / `clippy -D warnings` 也在 `checks/all.sh` 里)
- [ ] 改了适配器:对应的端到端检查通过(`omp-demo.sh` / `omp-display.sh` / `hermes-demo.sh` / `codex-demo.sh` / `dsh-demo.sh`;管理界面 `ui-rust.js`)
- [ ] 新增 / 改动的行为都有断言,且确认过「把 bug 放回去它就变红」

## 自查

- [ ] 改了翻译逻辑(遮罩 / 提示词 / 守卫):已升 `crates/tcn-gateway/src/cache.rs` 的 `PIPELINE_VERSION`
- [ ] 改了 `_bsc_kit.py`:三份已同步(`checks/kit-sync.py` 通过)
- [ ] 新增可配项:`config.rs`(默认值与校验)、`registry.rs` 注册表、读它的适配器及其 README 能力说明都已同步
- [ ] 用户可见的行为变化已写进 `CHANGELOG.md`
- [ ] 没有提交密钥、本机绝对路径或运行产物(`config.json5`、`logs/`、`data/`、`records/`)
