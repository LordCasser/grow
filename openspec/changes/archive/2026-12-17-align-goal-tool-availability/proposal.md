## Why

普通会话里，explore 收到并主动调用了没有目标可读的 get_goal。工具执行失败时，Solaris 1.3 的回执只留下 tool-execution-failed，导致实时界面未能按已有工具失败契约展示具体原因。

## What Changes

按当前会话是否存在 Goal 控制主、子会话的查询工具。保留授权上限及用户的禁用设置。让实时工具失败事件带上本次调用可用的具体说明。
