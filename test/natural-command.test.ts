// 自然语言 Studio 命令的严格整句解析：只认用户的明确祈使句；问句、夹带后续请求、普通聊天都不拦截。
import { describe, expect, it } from "vitest";
import {
  parseNaturalCommand,
  resolveApprovalAlias,
  resolveThinkingAlias,
} from "../src/renderer/src/features/composer/natural-command.ts";

describe("自然语言命令解析", () => {
  it("模型切换：中文 / 英文 / 引号 / 句末标点 / 带档位后缀", () => {
    expect(parseNaturalCommand("把模型切换为 deepseek-v4.1-flash")).toEqual({
      kind: "model",
      target: "deepseek-v4.1-flash",
    });
    expect(parseNaturalCommand("变更模型为 deepseek-v4.1-flash")).toEqual({
      kind: "model",
      target: "deepseek-v4.1-flash",
    });
    expect(parseNaturalCommand("切换模型到 openai/gpt-5.2:high")).toEqual({
      kind: "model",
      target: "openai/gpt-5.2:high",
    });
    expect(parseNaturalCommand("模型切换为 DeepSeek V4.1 Flash 模型。")).toEqual({
      kind: "model",
      target: "DeepSeek V4.1 Flash",
    });
    expect(parseNaturalCommand("把模型换成 “DeepSeek V4.1 Flash”")).toEqual({
      kind: "model",
      target: "DeepSeek V4.1 Flash",
    });
    expect(parseNaturalCommand("请帮我切换模型为 deepseek-v4.1-flash")).toEqual({
      kind: "model",
      target: "deepseek-v4.1-flash",
    });
    expect(parseNaturalCommand("请你把我们的模型修改为1017后缀的DeepSeek模型")).toEqual({
      kind: "model",
      target: "1017后缀的DeepSeek",
    });
    expect(parseNaturalCommand("麻烦你把当前会话的模型修改为 DeepSeek 1017 模型")).toEqual({
      kind: "model",
      target: "DeepSeek 1017",
    });
    expect(parseNaturalCommand("请将我们的模型调整为 openai/gpt-5.2:max")).toEqual({
      kind: "model",
      target: "openai/gpt-5.2:max",
    });
    expect(parseNaturalCommand("使用模型 deepseek-v4.1-flash")).toEqual({
      kind: "model",
      target: "deepseek-v4.1-flash",
    });
    expect(parseNaturalCommand("切换模型 deepseek-v4.1-flash")).toEqual({
      kind: "model",
      target: "deepseek-v4.1-flash",
    });
    expect(parseNaturalCommand("please switch model to gpt-5.2")).toEqual({
      kind: "model",
      target: "gpt-5.2",
    });
    expect(parseNaturalCommand("change current model to anthropic/claude-sonnet-4")).toEqual({
      kind: "model",
      target: "anthropic/claude-sonnet-4",
    });
    expect(parseNaturalCommand("switch to model deepseek-chat")).toEqual({
      kind: "model",
      target: "deepseek-chat",
    });
    expect(parseNaturalCommand("model as gpt-5")).toEqual({ kind: "model", target: "gpt-5" });
  });

  it("思考强度：别名、中英文、短形式只认已知档位", () => {
    expect(parseNaturalCommand("把思考强度设置为 high")).toEqual({ kind: "effort", requested: "high" });
    // 明确祈使句但值不认识：解析命中，执行层给出「可选档位」错误并恢复草稿。
    expect(parseNaturalCommand("把思考强度设置为 turbo")).toEqual({ kind: "effort", requested: "turbo" });
    expect(parseNaturalCommand("thinking effort 调整为 low")).toEqual({ kind: "effort", requested: "low" });
    expect(parseNaturalCommand("思考强度设为最高")).toEqual({ kind: "effort", requested: "最高" });
    expect(parseNaturalCommand("把思考等级改为中等")).toEqual({ kind: "effort", requested: "中等" });
    expect(parseNaturalCommand("set thinking effort to max")).toEqual({ kind: "effort", requested: "max" });
    expect(parseNaturalCommand("effort high")).toEqual({ kind: "effort", requested: "high" });
    expect(parseNaturalCommand("thinking effort = extra high")).toEqual({
      kind: "effort",
      requested: "extra high",
    });
    expect(parseNaturalCommand("把模型的推理强度改为高")).toEqual({ kind: "effort", requested: "高" });
    expect(parseNaturalCommand("把我们的思考档位设置为最高")).toEqual({ kind: "effort", requested: "最高" });
    expect(parseNaturalCommand("将当前会话的思考强度修改为 extra high")).toEqual({
      kind: "effort",
      requested: "extra high",
    });
    expect(parseNaturalCommand("模型的推理档位调整为 max")).toEqual({ kind: "effort", requested: "max" });
    expect(parseNaturalCommand("set our model's reasoning effort to high")).toEqual({
      kind: "effort",
      requested: "high",
    });
    expect(resolveThinkingAlias("最高")).toBe("max");
    expect(resolveThinkingAlias("最高档")).toBe("max");
    expect(resolveThinkingAlias("Extra High")).toBe("xhigh");
    expect(resolveThinkingAlias("关闭")).toBe("off");
    expect(resolveThinkingAlias("自动")).toBe("auto");
    expect(resolveThinkingAlias("turbo")).toBeNull();
    // 短形式夹着普通句子不能拦截。
    expect(parseNaturalCommand("effort high is useful for this task")).toBeNull();
    expect(parseNaturalCommand("思考强度为什么影响速度")).toBeNull();
  });

  it("模式：进入 / 退出 Plan，切回 Build（普通模式）", () => {
    for (const input of [
      "进入 plan 模式",
      "开启计划模式",
      "切换到 Plan 模式",
      "请切回 plan 模式",
      "enter plan mode",
      "turn on plan mode",
      "switch to plan mode",
    ]) {
      expect(parseNaturalCommand(input), input).toEqual({ kind: "mode", mode: "plan" });
    }
    for (const input of [
      "退出 plan 模式",
      "关闭计划模式",
      "切回 build 模式",
      "进入 build 模式",
      "切换到普通模式",
      "exit plan mode",
      "disable plan mode",
      "switch to build mode",
      "back to normal mode",
      "enter build mode",
    ]) {
      expect(parseNaturalCommand(input), input).toEqual({ kind: "mode", mode: "build" });
    }
  });

  it("权限 / 审批模式：四档别名", () => {
    expect(parseNaturalCommand("权限切换为全自动")).toEqual({ kind: "approval", requested: "全自动" });
    expect(parseNaturalCommand("把权限模式改为自动写入")).toEqual({ kind: "approval", requested: "自动写入" });
    expect(parseNaturalCommand("审批模式设置为询问并记住")).toEqual({
      kind: "approval",
      requested: "询问并记住",
    });
    expect(parseNaturalCommand("权限切换为 write")).toEqual({ kind: "approval", requested: "write" });
    expect(parseNaturalCommand("permission to yolo")).toEqual({ kind: "approval", requested: "yolo" });
    expect(parseNaturalCommand("set approval mode to always ask")).toEqual({
      kind: "approval",
      requested: "always ask",
    });
    expect(resolveApprovalAlias("全自动")).toBe("yolo");
    expect(resolveApprovalAlias("ask and remember")).toBe("always-ask-cached");
    expect(resolveApprovalAlias("自动写入")).toBe("write");
    expect(resolveApprovalAlias("随便")).toBeNull();
  });

  it("Dynamic Workflow 开关", () => {
    for (const input of [
      "开启 dynamic workflow",
      "打开 dynamic workflow 功能",
      "启用动态工作流",
      "enable dynamic workflow",
      "turn on the dynamic workflow plugin",
      "please enable dynamic workflow setting",
    ]) {
      expect(parseNaturalCommand(input), input).toEqual({ kind: "dynamicWorkflow", on: true });
    }
    for (const input of [
      "关闭 dynamic workflow",
      "关掉动态工作流",
      "禁用 dynamic workflow",
      "turn off dynamic workflow",
      "disable the dynamic workflow",
      "把 dynamic workflow 关掉",
    ]) {
      expect(parseNaturalCommand(input), input).toEqual({ kind: "dynamicWorkflow", on: false });
    }
  });

  it("会话开关：扩展上下文 / 技能清单 / 顾问 / 电脑操作", () => {
    expect(parseNaturalCommand("开启 extended context")).toEqual({
      kind: "sessionToggle",
      name: "extendedContext",
      on: true,
    });
    expect(parseNaturalCommand("关闭扩展上下文")).toEqual({
      kind: "sessionToggle",
      name: "extendedContext",
      on: false,
    });
    expect(parseNaturalCommand("打开 skill listing")).toEqual({
      kind: "sessionToggle",
      name: "skillful",
      on: true,
    });
    expect(parseNaturalCommand("关闭技能清单")).toEqual({
      kind: "sessionToggle",
      name: "skillful",
      on: false,
    });
    expect(parseNaturalCommand("turn on advisor")).toEqual({
      kind: "sessionToggle",
      name: "advisor",
      on: true,
    });
    expect(parseNaturalCommand("disable the advisor")).toEqual({
      kind: "sessionToggle",
      name: "advisor",
      on: false,
    });
    expect(parseNaturalCommand("启用电脑操作")).toEqual({
      kind: "sessionToggle",
      name: "computer",
      on: true,
    });
    expect(parseNaturalCommand("把 extended context 关掉")).toEqual({
      kind: "sessionToggle",
      name: "extendedContext",
      on: false,
    });
  });

  it("不拦截问句、普通聊天、混合请求、斜杠命令和过长消息", () => {
    for (const input of [
      "",
      "hello",
      "你好",
      "把模型切换为 deepseek-v4.1-flash 吗",
      "把模型切换为 deepseek-v4.1-flash 怎么样？",
      "把模型切换为 deepseek-v4.1-flash 后帮我写代码",
      "把模型切换为 deepseek-v4.1-flash 然后继续",
      "把模型修改为1017后缀的DeepSeek模型后帮我写代码",
      "为什么模型切换为 deepseek 会更慢",
      "为什么把模型修改为1017后缀的DeepSeek模型",
      "切换模型有什么用",
      "思考强度设置得太高会导致什么",
      "思考强度为什么影响速度",
      "思考强度设置为多少",
      "把思考强度设置为什么",
      "把模型的推理强度为什么改不了",
      "把模型的推理强度改成什么",
      "权限切换为多少",
      "switch model to what",
      "set thinking effort to how",
      "怎么开启 dynamic workflow",
      "dynamic workflow 是怎么工作的？",
      "开启 workflow 分析一下这个项目",
      "进入 plan 模式帮我分析这个项目",
      "为什么进入 plan 模式后不能改文件",
      "权限改为全自动好吗",
      "权限为什么会被改为全自动",
      "开启 advisor 之后会怎样",
      "switch model to gpt-5.2 is slow",
      "can you switch model to gpt-5.2",
      "/model gpt-5.2",
      "!switch model to gpt-5.2",
      "第一行\n把模型切换为 gpt-5.2",
      "x".repeat(401),
    ]) {
      expect(parseNaturalCommand(input), input).toBeNull();
    }
  });
});
