#!/bin/sh
# Installs the latest master-agent release for this Mac into ~/.local/bin.
#
#   curl -fsSL https://master-agent-app.web.app | sh
#
# Everything is in main(), called on the last line: a download cut short runs nothing.
set -eu

main() {
  releases=https://github.com/trmquang93/master-agent-app/releases
  bin="$HOME/.local/bin"

  fail() {
    echo "master-agent was not installed: $1" >&2
    exit 1
  }

  [ "$(uname -s)" = Darwin ] || fail "it needs macOS."
  case "$(uname -m)" in
    arm64 | aarch64) arch=aarch64 ;;
    x86_64) arch=x86_64 ;;
    *) fail "there is no build for this processor ($(uname -m))." ;;
  esac

  # GitHub sends /latest on to the page of the newest release, whose address ends in its tag
  url=$(curl --proto '=https' -fsSLI -o /dev/null -w '%{url_effective}' "$releases/latest") || fail "could not reach GitHub."
  tag=${url##*/}
  case "$tag" in
    v[0-9]*) ;;
    *) fail "found no published release." ;;
  esac
  name="master-agent-$tag-$arch-apple-darwin"

  tmp=$(mktemp -d) || fail "could not make a temporary folder."
  trap 'rm -rf "$tmp"' EXIT
  curl --proto '=https' -fsSL -o "$tmp/$name.tar.gz" "$releases/download/$tag/$name.tar.gz" || fail "could not download $name.tar.gz."
  tar -xzf "$tmp/$name.tar.gz" -C "$tmp" || fail "the download is damaged."
  mkdir -p "$bin" && install -m 755 "$tmp/$name/master-agent" "$bin/master-agent" || fail "could not write to $bin."

  echo "master-agent $tag is installed in $bin."
  case ":$PATH:" in
    *":$bin:"*) ;;
    *)
      echo
      echo "$bin is not on your PATH. Add it with this line:"
      echo
      echo '  echo '\''export PATH="$HOME/.local/bin:$PATH"'\'' >> ~/.zshrc && source ~/.zshrc'
      ;;
  esac
  echo
  echo "Next, start it in your project:"
  echo
  echo "  cd your-project"
  echo "  master-agent"
}

main
