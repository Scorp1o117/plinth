// Component-local copy until the preview is integrated into the Chat catalogs.
export const previewCopy = {
  'zh-CN': {
    openai: '兼容 OpenAI', local: '本地模型', none: '未选择', external: '外部服务', candidate: '外部候选模型',
    saved: '使用已保存的凭据', anonymous: '不使用凭据',
    preview: '仅请求上方地址的模型列表，不发送对话内容，也不切换本地模型',
    confirm: '确认获取模型列表', cancel: '取消预览', loading: '正在获取模型列表…',
    choose: '选择外部候选模型', check: '正在核对选择…', select: '预览选择',
    ready: '尚未验证模型能力，仍可选择预览', empty: '此服务没有返回可选模型',
    selected: '仅供预览，本地选择未变', revoked: '授权已变更，请重新核对服务',
    failed: '无法完成预览，请核对服务地址和授权后重新预览',
  },
  en: {
    openai: 'OpenAI-compatible', local: 'Local model', none: 'None selected', external: 'External service', candidate: 'External candidate',
    saved: 'Use saved credentials', anonymous: 'No credentials',
    preview: 'Request only the model list at the address above. No chat content is sent and the local model stays unchanged.',
    confirm: 'Confirm and load models', cancel: 'Cancel preview', loading: 'Loading models…',
    choose: 'Choose an external candidate', check: 'Checking selection…', select: 'Preview selection',
    ready: 'Model capabilities are unverified. You can still preview a selection.', empty: 'This service returned no models.',
    selected: 'Preview only. Your local selection is unchanged.', revoked: 'Authorization changed. Check the service again.',
    failed: 'Preview unavailable. Check the service address and authorization, then preview again.',
  },
};
