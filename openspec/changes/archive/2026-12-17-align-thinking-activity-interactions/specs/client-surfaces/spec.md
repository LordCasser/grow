## ADDED Requirements

### Requirement: Activity interactions follow visible rows

Pager SHALL 让活动组的导航、折叠和连击与当前可见的摘要及成员一致。

#### Scenario: 组首思考被设置隐藏
- **WHEN** 已展开的活动组以隐藏的思考为首项，所选位置只有摘要
- **THEN** 快捷键提示和 Enter 操作指向组摘要，不打开隐藏的思考正文。

#### Scenario: 运行中的思考已处于短预览
- **WHEN** 用户在已展开的组内收起思考正文，再在短预览上按左键
- **THEN** 先收回成员正文，再收起所在组，活动预览保持可见。

#### Scenario: 跳到折叠组或原选中行被隐藏
- **WHEN** 用户跳到以折叠组结束的记录末尾、手动收回组内正文或隐藏选中的思考
- **THEN** 选中位置落在可见的可选行，没有可选行时清除选择。

#### Scenario: 快速分别点击摘要与首成员
- **WHEN** 同一条目下的摘要与首成员各被单击一次
- **THEN** 两次单击不触发双击，双击同一目标仍操作该目标。

### Requirement: Thinking layout preserves visible content across clipping and resize

Pager SHALL 保持思考正文的可读性及其与相邻记录的间距。

#### Scenario: 顶部裁剪了思考标题
- **WHEN** 选中条目的标题滚出视口，仅正文仍然可见
- **THEN** 折叠箭头不覆盖正文。若只裁掉组摘要，仍能在可见的成员标题上显示箭头。

#### Scenario: 隐藏组尾思考
- **WHEN** 活动组末尾的思考被隐藏，后面是回答
- **THEN** 摘要或最后一个可见成员与回答之间保留一行间距。

#### Scenario: 阅读思考正文时改变终端宽度
- **WHEN** 非跟随模式下视口顶部位于单独思考或组首思考的正文，终端宽度发生变化且下方内容充足
- **THEN** 正文仍按原逻辑行定位，组摘要和预估高度不使其跳到相邻行或下一条记录。
