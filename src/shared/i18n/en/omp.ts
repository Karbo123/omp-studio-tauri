import type { MessageEntry } from "../index.ts";
import type { omp as zhCN } from "../zh-CN/omp.ts";

export const omp = {
  finding: "Looking for omp…",
  "source.other": "managed by {name}",
  "source.studio": "managed separately by omp-studio",
  "source.studio.note": "This is a separate copy in omp-studio's own directory, not the omp installed on your system.",
  "source.user": "installed by you",
  downloading: "Downloading omp {version}…",
  "downloading.latest": "Looking for the latest version…",
  progress: "{done} of {total} downloaded",
  verifying: "Verifying…",
  verifyFailed: "The file failed verification and was discarded.",
  "takeover.title": "Found a script-based omp",
  "takeover.body":
    "omp-studio can't launch script-based installs (such as npm). To use omp-studio, install a separate official omp in omp-studio's own directory and put it first on your user PATH; the existing script file stays.",
  "takeover.exeTitle": "Found an omp you installed yourself",
  "takeover.exeBody":
    "omp-studio can install a separate official omp in its own directory for its own use, without replacing the omp you installed. That copy is put first on your user PATH, so newly opened terminals may prefer it.",
  "takeover.otherTitle": "Found an omp managed by {name}",
  "takeover.otherBody":
    "omp-studio can install a separate official omp in its own directory for its own use, without replacing {name}'s omp. That copy is put first on your user PATH, so newly opened terminals may prefer it.",
  // macOS / Linux：不改 PATH（没有用户 PATH 可写），omp-studio 装的那份只给它自己用。
  "takeover.bodyStudioOnly":
    "omp-studio can't launch script-based installs (such as npm). To use omp-studio, install a separate official omp in omp-studio's own directory for its own use, without replacing your existing omp; the omp in your terminal stays unchanged.",
  "takeover.exeBodyStudioOnly":
    "omp-studio can install a separate official omp in its own directory for its own use, without replacing the omp you installed; the omp your terminal runs stays unchanged.",
  "takeover.otherBodyStudioOnly":
    "omp-studio can install a separate official omp in its own directory for its own use, without replacing {name}'s omp; the omp your terminal runs stays unchanged.",
  "takeover.keepOther": "Keep using {name}'s",
  "takeover.where": "Location: {path}",
  "takeover.whereVersion": "Location: {path} · {version}",
  "takeover.yes": "Install separate copy",
  "takeover.install": "Install separate copy",
  "takeover.confirmTitle": "Install a separate omp managed by omp-studio?",
  "takeover.switch": "Install a separate copy…",
  "takeover.no": "Cancel",
  "takeover.keep": "Keep using mine",
  "takeover.declined": "This kind of install can't be used right now.",
  "unusable.title": "Can't start this omp",
  reconsider: "Choose again",
  addPath: "Terminal",
  "addPath.note": "Restart open terminals to pick it up",
  "addPath.yes": "Add to PATH",
  "addPath.failed": "Couldn't change your user PATH: {message}",
  outdated: "omp {current} is too old. Version {min} or newer is required.",
  upgrade: "Upgrade",
  upgrading: "Upgrading…",
  upgradeDone: "Upgrade finished.",
  upgradeFailed: "The upgrade didn't succeed (exit code {code}).",
  updateByManager: "Update omp from {name}.",
  updatedTo: "Updated to {version}. New tasks will use it",
  checkUpdate: "Check for updates",
  checkFailed: "Couldn't check for updates: {message}",
  upToDate: "You're up to date",
  newVersion: "New version {version} available",
  "autoUpdate.noteOther": "New versions are never installed automatically",
  path: "omp path",
  "error.title": "Couldn't start omp",
  "error.discover": "Couldn't find a usable omp.",
  "error.download": "Couldn't get omp from the build service. Check your network and try again.",
  "error.verify": "The downloaded file failed verification and was discarded. Trying again downloads it again.",
  "error.install": "Couldn't put omp into its install folder.",
  "error.path": "Couldn't change your user PATH.",
  "error.details": "Show details",
  retry: "Try again",
  openSettings: "Open settings",
  "missing.title": "omp is required",
  "missing.body":
    "Download the official build from {source} (about {size}); it's added to your user PATH and kept updated. Any version works, including older versions already installed.",
  "missing.bodyNoSize":
    "Download the official build from {source}; it's added to your user PATH and kept updated. Any version works, including older versions already installed.",
  "missing.bodyStudioOnly":
    "Download the official build from {source} (about {size}) for Studio's own use; it's kept updated. Any version works, including older versions already installed.",
  "missing.bodyNoSizeStudioOnly":
    "Download the official build from {source} for Studio's own use; it's kept updated. Any version works, including older versions already installed.",
  "missing.titleVersion": "omp is required (latest: {version})",
  install: "Download and install the latest version",
  recheck: "I've installed omp, check again",
  cancelDownload: "Cancel download",
} satisfies Record<keyof typeof zhCN, MessageEntry>;
