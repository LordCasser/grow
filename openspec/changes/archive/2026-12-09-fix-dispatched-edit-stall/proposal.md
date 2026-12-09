## Why
从 Grow 主目录启动会话并批准编辑 config.toml 后，界面仍提示等待审批。会话记录显示审批已完成，工具在写入前捕获工作区快照，上一个快照已收录超过 19 万个快照仓库内部文件。

## What Changes
纠正已派发工具的活动状态，并将 Grow 主目录中的机器数据排除在工作区快照、预览及文件回退范围之外。

## Impact
涉及 grow-runtime 的 Solaris 工具事件投影和 shadow Git 工作区操作。
