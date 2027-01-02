#!/usr/bin/env bash

# 在项目根目录运行。脚本会暂存当前目录下所有未忽略的更改，提交后推送本地 master。
# 执行前核对分支和待提交文件。跟踪模式会打印命令，提交信息里不要带凭据或账单内容。

# 未设置的位置参数会触发 -u，完全省略参数时会先于下方空串判断退出。
set -Eeuxo pipefail

if [[ $1 ]]; then

	git add .

	# 第一个参数作为整条提交信息，调用时用引号包住含空格的内容。
	git commit -m "$1"

	# 推送目标固定为 origin 的 master，请先确认本地提交也在这个分支上。
	git push origin master

	# # 推送至 Gitee 远程仓库
	# git push gitee master
	
else
	echo "请提供参数。"
fi