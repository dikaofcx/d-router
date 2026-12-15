(() => {
  const PROVIDER_PRESETS = Object.freeze([
    Object.freeze({ id: 'openai', label: 'OpenAI', name: 'OpenAI', baseUrl: 'https://api.openai.com/v1', format: 'open_ai', icon: '/assets/icons/openai.svg', description: 'Official OpenAI API. Create an API key in the OpenAI dashboard, then map aliases to model IDs such as gpt-4.1.' }),
    Object.freeze({ id: 'anthropic', label: 'Anthropic', name: 'Anthropic', baseUrl: 'https://api.anthropic.com/v1', format: 'anthropic', icon: '/assets/icons/anthropic.svg', description: 'Native Anthropic Messages API. Use an Anthropic API key and model IDs such as claude-sonnet-4-5.' }),
    Object.freeze({ id: 'gemini', label: 'Google Gemini', name: 'Google Gemini', baseUrl: 'https://generativelanguage.googleapis.com/v1beta/openai/', format: 'open_ai', icon: '/assets/icons/gemini.svg', description: 'Gemini through its OpenAI-compatible endpoint. Use a Google AI Studio API key.' }),
    Object.freeze({ id: 'groq', label: 'Groq', name: 'Groq', baseUrl: 'https://api.groq.com/openai/v1', format: 'open_ai', icon: '/assets/icons/groq.svg', description: 'Fast inference on Groq hardware. Use a Groq API key and model IDs such as llama-3.3-70b-versatile.' }),
    Object.freeze({ id: 'mistral', label: 'Mistral', name: 'Mistral', baseUrl: 'https://api.mistral.ai/v1', format: 'open_ai', icon: '/assets/icons/mistral.svg', description: 'Mistral AI API. Use a Mistral API key and model IDs such as mistral-large-latest.' }),
    Object.freeze({ id: 'deepseek', label: 'DeepSeek', name: 'DeepSeek', baseUrl: 'https://api.deepseek.com/v1', format: 'open_ai', icon: '/assets/icons/deepseek.svg', description: 'DeepSeek API. Use a DeepSeek API key and model IDs such as deepseek-chat.' }),
    Object.freeze({ id: 'xai', label: 'xAI', name: 'xAI', baseUrl: 'https://api.x.ai/v1', format: 'open_ai', icon: '/assets/icons/xai.svg', description: 'xAI Grok API. Use an xAI API key and model IDs such as grok-3.' }),
    Object.freeze({ id: 'openrouter', label: 'OpenRouter', name: 'OpenRouter', baseUrl: 'https://openrouter.ai/api/v1', format: 'open_ai', icon: '/assets/icons/openrouter.svg', description: 'One key for many providers. Model IDs look like openai/gpt-4.1; map them to public aliases.' }),
    Object.freeze({ id: 'together', label: 'Together AI', name: 'Together AI', baseUrl: 'https://api.together.xyz/v1', format: 'open_ai', icon: '/assets/icons/together.svg', description: 'Together AI inference. Use a Together API key and model IDs such as meta-llama/Llama-3.3-70B-Instruct-Turbo.' }),
    Object.freeze({ id: 'fireworks', label: 'Fireworks AI', name: 'Fireworks AI', baseUrl: 'https://api.fireworks.ai/inference/v1', format: 'open_ai', icon: '/assets/icons/fireworks.svg', description: 'Fireworks AI inference. Use a Fireworks API key and model IDs such as accounts/fireworks/models/llama-v3p3-70b-instruct.' }),
    Object.freeze({ id: 'perplexity', label: 'Perplexity', name: 'Perplexity', baseUrl: 'https://api.perplexity.ai', format: 'open_ai', icon: '/assets/icons/perplexity.svg', description: 'Perplexity Sonar API. Use a Perplexity API key and model IDs such as sonar.' }),
    Object.freeze({ id: 'cerebras', label: 'Cerebras', name: 'Cerebras', baseUrl: 'https://api.cerebras.ai/v1', format: 'open_ai', icon: '/assets/icons/cerebras.svg', description: 'Cerebras fast inference. Use a Cerebras API key and model IDs such as llama3.3-70b.' }),
    Object.freeze({ id: 'cohere', label: 'Cohere', name: 'Cohere', baseUrl: 'https://api.cohere.com/compatibility/v1', format: 'open_ai', icon: '/assets/icons/cohere.svg', description: 'Cohere through its OpenAI-compatible endpoint. Use a Cohere API key.' }),
    Object.freeze({ id: 'vercel-ai-gateway', label: 'Vercel AI Gateway', name: 'Vercel AI Gateway', baseUrl: 'https://ai-gateway.vercel.sh/v1', format: 'open_ai', icon: '/assets/icons/vercel.svg', description: 'One AI Gateway API key for many models. Upstream IDs look like anthropic/claude-sonnet-4.5; map them to public aliases.' }),
    Object.freeze({ id: 'ollama', label: 'Ollama (local)', name: 'Ollama', baseUrl: 'http://localhost:11434/v1', format: 'open_ai', icon: '/assets/icons/ollama.svg', description: 'Local Ollama server. No API key needed; base URL must stay on localhost.' }),
  ]);

  function applyPreset(preset) {
    if (!preset) return null;
    return {
      name: preset.name,
      base_url: preset.baseUrl,
      format: preset.format,
      icon: preset.icon,
      note: preset.description,
    };
  }

  const api = Object.freeze({ PROVIDER_PRESETS, applyPreset });
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else window.DRouterProviderPresets = api;
})();
