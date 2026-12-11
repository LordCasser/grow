使用现有发布流程。Cargo 工作区版本、锁文件和版本化发布说明共同确定发行内容。版本提交归档后，从同一提交创建附注标签 v3.0.6，执行 `bash scripts/validate-release.sh v3.0.6`。由官方 release.yml 校验标签对应的提交并发布产物。
