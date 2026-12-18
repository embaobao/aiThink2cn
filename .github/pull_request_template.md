## 变更说明

<!-- 改了什么、为什么。几句话说清。 -->

## 验证

<!-- 跑了哪些检查、结果是什么。贴真实输出,不要写「已测试」。 -->

- [ ] `checks/all.sh` → `ALL CHECKS PASSED`
- [ ] 改了适配器:对应的端到端检查通过(`omp-demo.sh` / `omp-display.sh` / `hermes-demo.sh` / `codex-demo.sh`)
- [ ] 新增 / 改动的行为都有断言,且确认过「把 bug 放回去它就变红」

## 自查

- [ ] 改了翻译逻辑(遮罩 / 提示词 / 守卫):已升 `PIPELINE_VERSION`
- [ ] 改了 `_bsc_kit.py`:两份已同步(`checks/kit-sync.py` 通过)
- [ ] 新增可配项:`config.yaml`、内核 `DEFAULTS`、网关 `_public_config`、适配器 README 的能力表都已同步
- [ ] 用户可见的行为变化已写进 `CHANGELOG.md`
- [ ] 没有提交密钥、本机绝对路径或日志产物
