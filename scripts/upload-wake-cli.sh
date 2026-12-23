#!/usr/bin/env bash
# 把单独的 wake-cli(npm 包 wake-wrapped 按平台下载的就是它)连同 `.sha256` 与字体许可证传到 Release。
# 用法: scripts/upload-wake-cli.sh TAG DIR   (DIR 里只有各平台的二进制)
#
# 已经传上去的绝不覆盖:二进制在就跳过;只缺 `.sha256` 就按 Release 上的那份算——重跑时本地是
# 另一次构建,哈希对不上。要重出坏的,先把二进制与它的 `.sha256` 都从 Release 删掉
set -euo pipefail
tag=$1
dir=$2

if command -v sha256sum >/dev/null; then sum=(sha256sum); else sum=(shasum -a 256); fi
# 一行 `<哈希>  <文件名>`,在文件所在目录里 `sha256sum -c` 就能验
hash_into() { (cd "$1" && "${sum[@]}" "$2") > "$3"; }

existing=$(gh release view "$tag" --json assets -q '.assets[].name')
uploaded() { grep -qxF "$1" <<< "$existing"; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for path in "$dir"/*; do
  name=$(basename "$path")
  if uploaded "$name"; then
    echo "skip existing $name"
    uploaded "$name.sha256" && continue
    gh release download "$tag" --pattern "$name" --dir "$work"
    hash_into "$work" "$name" "$work/$name.sha256"
  elif uploaded "$name.sha256"; then
    echo "$name.sha256 is from an earlier build; delete it from the release and run this again" >&2
    exit 1
  else
    hash_into "$dir" "$name" "$work/$name.sha256"
    gh release upload "$tag" "$path"
  fi
  gh release upload "$tag" "$work/$name.sha256"
done

# wake-cli 里编进了年度总结用的字(WakeCard,由 Mona Sans 切出,SIL OFL 1.1),许可证要跟着每一份
# 走:安装包与 npm 包里都带着,单独下载二进制的人从这里拿
license=wake-cli-OFL.txt
if uploaded "$license"; then
  echo "skip existing $license"
else
  cp "$(dirname "$0")/../crates/wake-core/assets/fonts/OFL.txt" "$work/$license"
  gh release upload "$tag" "$work/$license"
fi
