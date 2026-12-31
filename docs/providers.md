# Providers and spending

## Model providers

Add a provider under Settings > Providers in the panel: choose one, paste its key, tick models and set limits. knightsaber tests the key before it saves it, encrypted with `KNIGHTSABER_SECRET_KEY`, and never shows it again. A key in the environment works too. A saved key wins over it, and it can only be switched off in the panel.

Any provider can be switched off, and its key, models and limits stay for later. When prompts use it, a dialog lists them and proposes another model for all of them: the backup that most of them have already, or else the one whose price is closest to the most expensive model that goes. Choose another one there, or a different one for single prompts. Only models that can run are offered. The prompts change and the provider goes off in one step, so no review comes in between. The same dialog comes before you switch off a model that is in use, and before you remove a provider. When nothing else can take over, it says which prompts would stop, and you can still go on.

Each step has its own model under Prompts in the panel, and can have a backup.

The first provider you add becomes the default for all prompts, whichever it is. Find gets the strongest of the models you ticked, and the steps that compare the change with the guides, check findings and write the summary get a cheaper one. When you tick none, knightsaber picks from everything the provider offers: a model that is known to do well, or else one by its price. Providers that you add later change nothing until you choose their models under Prompts. When the first key comes from the environment, switch on one of its models under Settings > Providers.

Claude and Gemini models are only allowed with their own provider, never through a platform that offers many models.

| Provider | Key | What happens to your code |
|---|---|---|
| Claude | `ANTHROPIC_API_KEY` | Not used for training. Zero retention only once Anthropic has [enabled it for your organization](https://platform.claude.com/docs/en/manage-claude/api-and-data-retention). Some models, such as Opus 5.6, require 30-day retention unless Anthropic approves an exception |
| OpenAI | `OPENAI_API_KEY` | [Not used for training](https://developers.openai.com/api/docs/guides/your-data). Answers are not stored. Logs against abuse are kept for up to 30 days |
| Gemini | `GEMINI_API_KEY` | Use a paid key, because Google may use unpaid prompts to improve its products. Paid prompts are still logged for a limited time against abuse. Zero retention needs [approval for your project](https://aistudio.google.com/docs/zdr) |
| Mistral | `MISTRAL_API_KEY` | May be used to improve the service until you [switch it off](https://help.mistral.ai/en/articles/455207-can-i-opt-out-of-my-input-or-output-data-being-used-for-training). Zero retention is separate, and [on request](https://docs.mistral.ai/admin/monitor-comply/zero-data-retention) |
| xAI | `XAI_API_KEY` | [Not used for training](https://docs.grok.com/developers/faq/security) without permission, kept for 30 days. A team admin can switch on zero retention in the console |
| DeepSeek | `DEEPSEEK_API_KEY` | [Its terms](https://cdn.deepseek.com/policies/en-US/deepseek-open-platform-terms-of-service.html) are not clear about it, and do not mention zero retention |
| OpenRouter | `OPENROUTER_API_KEY` | Follows your account settings. Providers that train on prompts are always excluded. [Zero retention](https://openrouter.ai/docs/guides/features/zdr.md) can be asked for with each call |
| Groq | `GROQ_API_KEY` | [Not kept by default](https://console.groq.com/docs/your-data), except for up to 30 days against abuse and errors. Zero retention under Data Controls switches that off too |
| MeshAPI | `MESHAPI_API_KEY` | Its zero retention covers [MeshAPI only](https://meshapi.ai/security). The model provider's own retention still applies |
| Vercel AI Gateway | `AI_GATEWAY_API_KEY` | Not used for training by Vercel. The model provider's own terms still apply. [Zero retention](https://vercel.com/docs/ai-gateway/security-and-compliance/zdr) can be asked for with each call, on a paid plan |
| Together AI | `TOGETHER_API_KEY` | [Zero retention](https://docs.together.ai/docs/administration/zero-data-retention.md) while "Prompt storage" is off, which is the default for new organizations. Models it passes on are then not available |
| Fireworks | `FIREWORKS_API_KEY` | [Not stored by default](https://docs.fireworks.ai/guides/security_compliance/data_handling.md) for open models, except where the law or abuse requires it |
| DeepInfra | `DEEPINFRA_API_KEY` | [Not stored](https://docs.deepinfra.com/account/data-privacy.md) |
| Cerebras | `CEREBRAS_API_KEY` | Prompts and answers are [not retained](https://www.cerebras.ai/privacy-policy) |
| Your own server | `OWN_SERVER_URL`, `OWN_SERVER_API_KEY` | Stays with you, or goes to wherever you deployed the model. More about [your own servers](#your-own-servers) |

To send the calls of another provider through a proxy, set its address under the name of its key with `URL` in place of `API_KEY`, such as `OPENROUTER_URL`. The server, the action and the command line tools all read it from the environment, and none of them starts its work with an address that cannot be used.

### The same model at several providers

When a model is switched on at more than one provider, such as `gpt-6.2-sol` at OpenAI and `openai/gpt-6.2-sol` at MeshAPI, these providers share the work:

1. Each review goes to the provider with the largest part of its own limits left. A whole review stays with one provider, so that its prompts stay cached.
2. Only providers that cost about the same as the chosen one, at most 10% more, share like this. A dearer one, or one without a known price, only steps in when the others cannot answer, the cheapest first.
3. When one cannot answer, for example because it is out of credit, the next one with the same model does. The backup model only comes after that.
4. A provider that is out of credit or refuses the key is asked last, until its key works again. knightsaber checks every key once a day. "Test key" on the page of the provider does it at once.

knightsaber does not know the balance of your accounts. It goes by the limits that you set for each provider, so set them to what you want to spend there. A provider that waits when its limit is reached takes no work from others, and hands work over only when it cannot answer for another reason.

Under Logs you see who answered. To keep a model away from a provider, switch it off there. Zero data retention counts here too. Code for your own server is never sent to another provider, and no own server steps in for one.

### Your own servers

You can connect as many of your own servers as you like, such as Ollama on a laptop and a model that you deployed in a cloud. Each has a name, a key, models, limits and a switch of its own. A step can use a model from any of them, and calls, spending and history show which one it was. A server has to speak the chat completions format.

Under Settings > Providers > Add provider, and in the first setup, these are ready to choose. The address can be changed:

| Server | Usual address |
|---|---|
| [Ollama](https://docs.ollama.com/openai) | `http://localhost:11434/v1` |
| [LM Studio](https://lmstudio.ai/docs/developer/openai-compat) | `http://localhost:1234/v1` |
| [vLLM](https://docs.vllm.ai/en/latest/getting_started/quickstart.html) | `http://localhost:8000/v1` |
| [llama.cpp](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md) | `http://localhost:9931/v1`. Older versions and its Docker examples use port 8080 |
| [LiteLLM](https://docs.litellm.ai/) | `http://localhost:4000` |
| Custom | Any other one |

- **Address.** It may be local. Addresses of cloud metadata services are refused, and redirects are not followed. In Docker, `localhost` is the container itself, so use `host.docker.internal` or the name of the other container. A program on your computer may have to listen on more than `localhost` for that, such as Ollama with `OLLAMA_HOST=0.0.0.0`.
- **Key.** Only if the server asks for one. It goes in `Authorization: Bearer`, or alone in a header that you name, such as `api-key` for Azure. When you change the address, enter the key again, because it is never sent to another address.
- **Models.** knightsaber asks the server for its list. When it has none, enter the names of the models by hand. Each of them is then tested with one short question, and again whenever you press "Test server".
- **Prices.** A model that you tick while you add a server counts as free. If yours costs money, set its price on the page of the server, so that the limits work.

A model behind Azure, for example, is a custom server with an address like `https://my-resource.openai.azure.com/openai/v1`, the header `api-key`, and the names of your deployments.

`OWN_SERVER_URL`, `OWN_SERVER_API_KEY` and `OWN_SERVER_KEY_HEADER` describe one server in the environment, which is also the only one for the action and the command line, as `own_server:model`. Add all others in the panel.

### How long your own server may take

One answer may take 20 minutes, and 15 minutes from every other provider. After that the backup is asked, if there is one, and the review tries again later. A slow machine reads and writes a review in many minutes, so begin with a small model and a small change, and look at the times under Logs.

### How much your own server reads at once

A model on your own server often reads far less at once than it could. Ollama for example starts with [4,096 tokens](https://docs.ollama.com/context-length) on a graphics card with less than 24 GiB, and can cut longer prompts without saying so.

Before a review, knightsaber asks the server how much its model reads. It understands Ollama, vLLM, llama.cpp and LM Studio, and other servers that name `max_model_len` or a similar number in their list of models. A review then makes its parts small enough to fit. When a server refuses a prompt as too long, the part is halved and tried again. A file that does not fit even alone is named under "Not reviewed", never skipped in silence.

Small parts mean more calls and a model that sees less of the code around a change. Set at least 16,000 tokens, and better 32,000:

| Server | Setting |
|---|---|
| Ollama | `OLLAMA_CONTEXT_LENGTH=32768` in its environment, or `num_ctx` in a Modelfile. The `num_ctx` of a request does not count in the format that knightsaber uses |
| vLLM | `--max-model-len 32768` |
| llama.cpp | `-c 32768` |
| LM Studio | The context length when you load the model |

Some lists name models that a key may not use. knightsaber notices when such a model is called, marks it as "Not available for this key", and uses the backup.

Create the Claude key for one workspace. Keys that cover a whole organization are not supported.

The command line reviewer does not read the panel. It takes a model for each step as `provider:model`, with `--finder`, `--verifier` and `--summarizer` or from the environment, and needs the key of each provider it uses there. Add a comma and a second model for a backup. `--instructions <file>` tells it what to look at hardest.

### Models for the search by meaning

[Merged pull requests](knowledge.md#search-by-meaning) can be found by what they mean. This needs a model for embeddings from OpenAI, Mistral, OpenRouter, Vercel AI Gateway, Together AI, Fireworks, DeepInfra or your own server, chosen under Settings > Memory. The other providers offer none in the common format. The summaries of merged pull requests go there, and for each review its title and the first 500 characters of the description. Known forms of keys are taken out first, and so is code in the description.

A model outside the list counts as $1 for a million tokens, which is more than usual, unless the provider reports the price. Preparing the memories counts for the limits of the day and of the provider, and the search of a review for that review.

### Zero data retention

Settings > Providers has a switch for it. It is off at first, and then nothing is different. While it is on, code only goes to providers that promise not to keep it. That counts for every step: reviews, checks, answers, reading rules and proofs.

| Provider | What the switch does |
|---|---|
| OpenRouter, Vercel AI Gateway | Asks for zero retention with every call. Models that cannot be called like that are marked |
| Claude, OpenAI, Gemini, Mistral, xAI, Groq, Together AI, your own server | Not used until you confirm that your account has it. Only you can know that. xAI also says so itself, and is not used when it says no |
| Fireworks, DeepInfra, Cerebras | Used as they are, because their documentation says that they do not store prompts |
| DeepSeek, MeshAPI | Not used |

A step without a model that can promise it does not run, and a review then says "Not reviewed". It never falls back to a provider without the promise.

At OpenRouter, "zero retention" alone also allows companies that may keep prompts to look for abuse. knightsaber leaves those out as well, so some models have no route left. OpenRouter's [public list](https://openrouter.ai/api/v1/endpoints/zdr) shows which ones have one.

What it does not promise:

- knightsaber cannot check what a provider does. A confirmation is your word, and counts until the key or the address changes.
- Providers may hold data for a short time to answer faster, in memory or on disk, often for up to a day.
- Providers may keep what the law requires, or what they flag as abuse.
- Work that is already running goes on as it began. What was sent before is not deleted.
- knightsaber itself still stores its reviews, and the command line reviewer does not know the switch.

## What it may spend

The panel holds these limits in US dollars. Settings > Spending has those for a day, a review and answers, and shows what each model cost today. Settings > Proofs and rules has those for a reading and a [proof](proofs.md).

- For a day, $10 at first. When it is reached, the check says so, and reviews wait until midnight UTC or until you raise the limit.
- For one review, $3 at first. The rest of a larger change is listed as not reviewed. Comparing rules and comments with the code runs beside the search for bugs. It takes at most about $0.50 of the limit, and begins nothing new once the review has cost half of it.
- For all answers in one pull request, $0.50 a day at first. They count for the day too. When the limit for the day or of a provider is reached, knightsaber says so once in the pull request and answers later.
- For reading the rules of one repository, $1 at first. What was read until then is kept, and the next reading goes on from there. It counts for the day too. A search for unwritten rules has the same limit.

Every provider also has a limit for a day and for a month, $5 and $50 for one that you add in the panel. One whose key comes from the environment starts with your limit for a day, and 31 times that for a month. When it is reached, another provider with [the same model](#the-same-model-at-several-providers) or the backup model answers, or the review waits until the limit resets. Choose that on the page of the provider. Days and months are in UTC.

The highest possible price of a call is set aside before it is sent, so parallel reviews cannot overshoot. A review may therefore stop a little before the limit. What the provider reports for a call counts first, then the price that you entered, the provider's own list, and [models.dev](https://models.dev). A model without a price cannot be switched on. One that was in use before prices were known counts as $10 and $50 for a million input and output tokens until its price arrives. A call that a restart or a crash cut off counts at its highest price.
