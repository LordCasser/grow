Solaris 在已批准调用上保留 interactionId。对普通工具，dispatchStarted 标记调用已进入执行；原生 ask_user 则在 dispatch 后等待答复。由 grow-runtime 在现有工具生命周期投影处区分二者。

工作区可能直接位于 Grow 主目录，也可能包含自定义 GROW_HOME。由 ShadowGitCheckpoints 依据实际 GrowPaths 确定工作区内的 state、cache、logs 和 bin 边界，在 Git 收集和比较文件时使用相同范围。保留用户 config.toml 等文件的回退能力，并在读取以前已收录机器数据的快照时应用同一边界。位于 state/worktrees 中的项目仍有自己的工作区范围。
