#!/usr/bin/env python3
"""Regression contract tests for the existing kwispr.sh CLI."""

from __future__ import annotations

import json
import unittest

from tests.kwispr_contract_utils import KwisprScriptHarness


class KwisprShellContractTest(unittest.TestCase):
    def test_failed_recorder_cleans_state_and_resolves_default_source(self) -> None:
        with KwisprScriptHarness() as h:
            h.write_env(KWISPR_API_KEY="test", KWISPR_PULSE_SOURCE="default", KWISPR_SOUNDS="0")
            recorder = h.bin / "ffmpeg"
            recorder.write_text('#!/bin/bash\nprintf "%s\\n" "$@" > "$KWISPR_CONTRACT_ROOT/recorder-args"\necho "input failed" >&2\nexit 1\n')
            recorder.chmod(0o755)
            result = h.run("toggle")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Could not start microphone", result.stderr)
            self.assertIn("@DEFAULT_SOURCE@", (h.root / "recorder-args").read_text())
            self.assertIn("input failed", (h.cache_dir / "recording-error.log").read_text())
            for name in ("current.pid", "current.path", "ffmpeg.fifo", "toggle.lock"):
                self.assertFalse((h.cache_dir / name).exists(), name)

    def test_continuation_hallucination_suffix_is_removed(self) -> None:
        for suffix in ("", ".", "...", "…", "!", "... \n"):
            with self.subTest(suffix=suffix), KwisprScriptHarness() as h:
                wav = h.make_wav(size=40000)
                h.write_env(
                    KWISPR_BACKEND="openai-transcriptions",
                    KWISPR_API_URL="http://127.0.0.1:19650/v1/audio/transcriptions",
                    KWISPR_AUTOPASTE="0",
                )
                h.fake_curl_response(200, {"text": f"И так далее. Продолжение следует{suffix}"})

                result = h.run("retry", str(wav))

                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(h.clipboard_text(), "И так далее.")
                self.assertEqual(wav.with_suffix(".txt").read_text(encoding="utf-8"), "И так далее.")

    def test_continuation_phrase_inside_dictation_is_preserved(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav(size=40000)
            h.write_env(
                KWISPR_BACKEND="openai-transcriptions",
                KWISPR_API_URL="http://127.0.0.1:19650/v1/audio/transcriptions",
                KWISPR_AUTOPASTE="0",
            )
            text = "Фраза «Продолжение следует...» была добавлена ошибочно."
            h.fake_curl_response(200, {"text": text})

            result = h.run("retry", str(wav))

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(h.clipboard_text(), text)

    def test_xdg_config_takes_precedence_over_legacy_repo_env(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav(size=40000)
            h.write_env(
                KWISPR_BACKEND="openai-transcriptions",
                KWISPR_API_URL="http://legacy.invalid/v1/audio/transcriptions",
                KWISPR_MODEL="legacy-model",
                KWISPR_AUTOPASTE="0",
            )
            h.write_config(
                KWISPR_BACKEND="openai-transcriptions",
                KWISPR_API_URL="http://127.0.0.1:19650/v1/audio/transcriptions",
                KWISPR_MODEL="xdg-model",
                KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"text": "configured"})

            result = h.run("retry", str(wav))

            self.assertEqual(result.returncode, 0, result.stderr)
            args = h.curl_invocations()[0]
            self.assertIn("http://127.0.0.1:19650/v1/audio/transcriptions", args)
            self.assertIn("model=xdg-model", args)
            self.assertNotIn("model=legacy-model", args)

    def test_missing_config_does_not_require_repository_dotenv(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav(size=40000)

            result = h.run("retry", str(wav))

            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Open Kwispr Settings", result.stderr)
            self.assertNotIn("Copy .env.example", result.stderr)

    def test_local_empty_transcript_is_clean_skip(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav(size=40000)
            h.write_env(
                KWISPR_BACKEND="openai-transcriptions",
                KWISPR_API_URL="http://127.0.0.1:19650/v1/audio/transcriptions",
                KWISPR_API_KEY="",
                KWISPR_MODEL="whisper-large-v3-turbo",
                KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"text": ""})

            result = h.run("retry", str(wav))

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertFalse((h.cache_dir / "last-failed.txt").exists())
            self.assertEqual(h.clipboard_text(), "")

    def test_remote_local_stt_empty_transcript_is_clean_skip(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav(size=40000)
            h.write_config(
                KWISPR_BACKEND="openai-transcriptions",
                KWISPR_API_URL="http://inference-box.lan:19650/v1/audio/transcriptions",
                KWISPR_LOCAL_STT_CONFIGURED="1",
                KWISPR_MODEL="remote-catalog-slug",
                KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"text": ""})

            result = h.run("retry", str(wav))

            self.assertEqual(result.returncode, 0, result.stderr)
            args = h.curl_invocations()[0]
            self.assertIn("http://inference-box.lan:19650/v1/audio/transcriptions", args)
            self.assertIn("model=remote-catalog-slug", args)
            self.assertFalse((h.cache_dir / "last-failed.txt").exists())

    def test_non_local_empty_transcript_records_retry(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav(size=40000)
            h.write_env(
                KWISPR_BACKEND="openai-transcriptions",
                KWISPR_API_URL="https://api.openai.com/v1/audio/transcriptions",
                KWISPR_API_KEY="sk-test",
                KWISPR_MODEL="whisper-1",
                KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"text": ""})

            result = h.run("retry", str(wav))

            self.assertNotEqual(result.returncode, 0)
            retry_path = (h.cache_dir / "last-failed.txt").read_text(encoding="utf-8").rstrip("\n")
            self.assertEqual(retry_path, str(wav))
            self.assertIn("kwispr.sh retry", h.clipboard_text())
            self.assertIn(str(wav), h.clipboard_text())

    def test_openai_compatible_request_fields_and_local_auth_omission(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav(size=40000)
            h.write_env(
                KWISPR_BACKEND="openai-transcriptions",
                KWISPR_API_URL="http://127.0.0.1:19650/v1/audio/transcriptions",
                KWISPR_API_KEY="",
                KWISPR_MODEL="whisper-large-v3-turbo",
                KWISPR_LANGUAGE="ru",
                KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"text": "привет"})
            h.cache_dir.mkdir(parents=True)
            (h.cache_dir / "last-failed.txt").write_text("stale.wav\n", encoding="utf-8")

            result = h.run("retry", str(wav))

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertFalse((h.cache_dir / "last-failed.txt").exists())
            args = h.curl_invocations()[0]
            self.assertIn("-F", args)
            self.assertIn("model=whisper-large-v3-turbo", args)
            self.assertIn("response_format=json", args)
            self.assertIn("temperature=0", args)
            self.assertIn("language=ru", args)
            self.assertTrue(any(arg == f"file=@{wav}" for arg in args))
            self.assertNotIn("Authorization: Bearer", "\n".join(args))
            self.assertFalse(any(arg.startswith("prompt=") for arg in args))
            self.assertNotIn("preserve_audio_tail=1", args)

    def test_openrouter_sends_input_audio_prompt_and_model(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav(size=40000)
            h.write_env(
                KWISPR_BACKEND="openrouter-chat",
                KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                KWISPR_API_KEY="sk-or-test",
                KWISPR_MODEL="openai/gpt-4o-mini-transcribe",
                KWISPR_AUDIO_FORMAT="wav",
                KWISPR_TRANSCRIPTION_PROMPT="transcribe exactly",
                KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"choices": [{"message": {"content": "hello"}, "finish_reason": "stop"}]})

            result = h.run("retry", str(wav))

            self.assertEqual(result.returncode, 0, result.stderr)
            args = h.curl_invocations()[0]
            self.assertIn("Content-Type: application/json", args)
            data_path = h.data_binary_path(args)
            payload = json.loads(data_path.read_text(encoding="utf-8"))
            self.assertEqual(payload["model"], "openai/gpt-4o-mini-transcribe")
            self.assertNotIn("max_tokens", payload)
            self.assertNotIn("reasoning", payload)
            content = payload["messages"][0]["content"]
            self.assertEqual(content[0], {"type": "text", "text": "transcribe exactly"})
            self.assertEqual(content[1]["type"], "input_audio")
            self.assertEqual(content[1]["input_audio"]["format"], "wav")
            self.assertTrue(content[1]["input_audio"]["data"])

    def test_openrouter_chat_controls_are_opt_in_and_validated(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h.write_config(KWISPR_BACKEND="openrouter-chat",
                           KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                           KWISPR_MODEL="google/gemini-flash", KWISPR_CHAT_MAX_TOKENS="8192",
                           KWISPR_CHAT_REASONING_EFFORT="minimal", KWISPR_AUTOPASTE="0")
            h.fake_curl_response(200, {"choices": [{"message": {"content": "готово"}, "finish_reason": "stop"}]})
            result = h.run("retry", str(wav))
            self.assertEqual(result.returncode, 0, result.stderr)
            payload = json.loads(h.data_binary_path(h.curl_invocations()[0]).read_text())
            self.assertEqual(payload["max_tokens"], 8192)
            self.assertEqual(payload["reasoning"], {"effort": "minimal"})
            self.assertEqual(h.clipboard_text(), "готово")

        for option in ({"KWISPR_CHAT_MAX_TOKENS": "0"}, {"KWISPR_CHAT_MAX_TOKENS": "32769"},
                       {"KWISPR_CHAT_MAX_TOKENS": "bad"}, {"KWISPR_CHAT_REASONING_EFFORT": "maximum"},
                       {"KWISPR_CHAT_ALLOW_EMPTY": "yes"}):
            with self.subTest(option=option), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(KWISPR_BACKEND="openrouter-chat",
                               KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                               KWISPR_AUTOPASTE="0", **option)
                result = h.run("retry", str(wav))
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(h.curl_invocations())

    def test_openrouter_rejects_incomplete_or_non_string_response_without_pasting(self) -> None:
        cases = ({"choices": [{"message": {"content": "partial"}, "finish_reason": "length"}]},
                 {"choices": [{"message": {"content": "missing reason"}}]},
                 {"choices": [{"message": {"content": ["not text"]}, "finish_reason": "stop"}]})
        for body in cases:
            with self.subTest(body=body), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(KWISPR_BACKEND="openrouter-chat",
                               KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                               KWISPR_AUTOPASTE="0")
                h.cache_dir.mkdir(parents=True)
                (h.root / "clipboard.txt").write_text("previous clipboard", encoding="utf-8")
                h.fake_curl_response(200, body)
                result = h.run("retry", str(wav))
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("incomplete or invalid", result.stderr)
                self.assertEqual((h.cache_dir / "last-failed.txt").read_text().strip(), str(wav))
                self.assertTrue(wav.exists())
                self.assertFalse(wav.with_suffix(".txt").exists())
                self.assertEqual(h.clipboard_text(), "previous clipboard")
                self.assertNotIn("kwispr.sh retry", h.clipboard_text())

    def test_openrouter_provider_timeout_400_retries_with_compressed_audio(self) -> None:
        timeout_body = {"error": {"message": "Provider returned error", "code": 400, "metadata": {
            "raw": '{"error":{"code":"invalid_parameter_error","message":"Download multimodal file timed out"}}',
            "provider_name": "Alibaba"}}}
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h._write_executable("ffmpeg", "#!/usr/bin/env bash\nprintf 'ID3mp3' > \"${@: -1}\"\n")
            h.write_config(KWISPR_BACKEND="openrouter-chat",
                           KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                           KWISPR_AUDIO_FORMAT="wav", KWISPR_AUTOPASTE="0")
            h.fake_curl_sequence(
                (400, timeout_body),
                (200, {"choices": [{"message": {"content": "long dictation"}, "finish_reason": "stop"}]}))

            result = h.run("retry", str(wav))

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(len(h.curl_invocations()), 2)
            first = json.loads((h.root / "curl_data_binary_call_0.json").read_text())
            second = json.loads((h.root / "curl_data_binary_call_1.json").read_text())
            self.assertEqual(first["messages"][0]["content"][1]["input_audio"]["format"], "wav")
            retry_audio = second["messages"][0]["content"][1]["input_audio"]
            self.assertEqual(retry_audio["format"], "mp3")
            self.assertEqual(retry_audio["data"], "SUQzbXAz")
            self.assertEqual(h.clipboard_text(), "long dictation")
            self.assertFalse((h.cache_dir / "last-failed.txt").exists())

    def test_transient_failures_retry_up_to_three_attempts_then_record_failure(self) -> None:
        for response in ((503, {"error": "busy"}), (429, {"error": "rate"}), ("000", "", 7)):
            with self.subTest(response=response), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(KWISPR_BACKEND="openai-transcriptions",
                               KWISPR_API_URL="https://api.openai.com/v1/audio/transcriptions",
                               KWISPR_API_KEY="sk-test", KWISPR_AUTOPASTE="0")
                h.fake_curl_sequence(response)
                result = h.run("retry", str(wav))
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(len(h.curl_invocations()), 3)
                self.assertEqual((h.cache_dir / "last-failed.txt").read_text().strip(), str(wav))

    def test_openrouter_transient_retry_resends_original_audio(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h._write_executable("ffmpeg", "#!/usr/bin/env bash\nexit 99\n")
            h.write_config(KWISPR_BACKEND="openrouter-chat",
                           KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                           KWISPR_AUDIO_FORMAT="wav", KWISPR_AUTOPASTE="0")
            h.fake_curl_sequence(
                (429, {"error": {"message": "rate limited"}}),
                (200, {"choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}]}))
            result = h.run("retry", str(wav))
            self.assertEqual(result.returncode, 0, result.stderr)
            second = json.loads((h.root / "curl_data_binary_call_1.json").read_text())
            self.assertEqual(second["messages"][0]["content"][1]["input_audio"]["format"], "wav")

    def test_truncated_response_after_200_header_is_retried_not_parsed(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h.write_config(KWISPR_BACKEND="openrouter-chat",
                           KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                           KWISPR_AUTOPASTE="0")
            h.fake_curl_sequence(
                (200, '{"choices": [{"message": {"content": "par', 18),
                (200, {"choices": [{"message": {"content": "complete"}, "finish_reason": "stop"}]}))
            result = h.run("retry", str(wav))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(len(h.curl_invocations()), 2)
            self.assertEqual(h.clipboard_text(), "complete")

    def test_client_timeout_is_not_retried(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h.write_config(KWISPR_BACKEND="openrouter-chat",
                           KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                           KWISPR_AUTOPASTE="0")
            h.fake_curl_sequence((200, "", 28))
            result = h.run("retry", str(wav))
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(len(h.curl_invocations()), 1)
            self.assertIn("HTTP 000", result.stderr)

    def test_payload_timeout_without_compression_is_not_resent(self) -> None:
        timeout_body = {"error": {"message": "Provider returned error", "metadata": {
            "raw": '{"error":{"message":"Download multimodal file timed out"}}'}}}
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h._write_executable("ffmpeg", "#!/usr/bin/env bash\nexit 1\n")
            h.write_config(KWISPR_BACKEND="openrouter-chat",
                           KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                           KWISPR_AUTOPASTE="0")
            h.fake_curl_sequence((400, timeout_body))
            result = h.run("retry", str(wav))
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(len(h.curl_invocations()), 1)
            self.assertEqual((h.cache_dir / "last-failed.txt").read_text().strip(), str(wav))

    def test_max_attempts_setting_disables_retries_and_is_validated(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h.write_config(KWISPR_BACKEND="openai-transcriptions",
                           KWISPR_API_URL="https://api.openai.com/v1/audio/transcriptions",
                           KWISPR_API_KEY="sk-test", KWISPR_AUTOPASTE="0",
                           KWISPR_STT_MAX_ATTEMPTS="1")
            h.fake_curl_sequence((503, {"error": "busy"}))
            result = h.run("retry", str(wav))
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(len(h.curl_invocations()), 1)
        for bad in ("0", "6", "x"):
            with self.subTest(bad=bad), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(KWISPR_STT_MAX_ATTEMPTS=bad, KWISPR_AUTOPASTE="0")
                result = h.run("retry", str(wav))
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("KWISPR_STT_MAX_ATTEMPTS", result.stderr)
                self.assertFalse(h.curl_invocations())

    def test_non_transient_client_errors_are_not_retried(self) -> None:
        for code, body in ((400, {"error": {"message": "invalid model"}}), (401, {"error": "auth"}),
                           (400, {"error": {"message": "bad", "param": "timeout_seconds"}})):
            with self.subTest(code=code, body=body), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(KWISPR_BACKEND="openrouter-chat",
                               KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                               KWISPR_AUTOPASTE="0")
                h.fake_curl_sequence((code, body))
                result = h.run("retry", str(wav))
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(len(h.curl_invocations()), 1)
                self.assertIn(f"HTTP {code}", result.stderr)

    def test_complete_empty_chat_is_clean_silence_only_when_enabled(self) -> None:
        for allow_empty in ("0", "1"):
            with self.subTest(allow_empty=allow_empty), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(KWISPR_BACKEND="openrouter-chat",
                               KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                               KWISPR_CHAT_ALLOW_EMPTY=allow_empty, KWISPR_AUTOPASTE="0")
                h.cache_dir.mkdir(parents=True)
                (h.root / "clipboard.txt").write_text("previous clipboard", encoding="utf-8")
                (h.cache_dir / "last-failed.txt").write_text("stale.wav\n", encoding="utf-8")
                h.fake_curl_response(200, {"choices": [{"message": {"content": ""}, "finish_reason": "stop"}]})
                result = h.run("retry", str(wav))
                self.assertEqual(result.returncode == 0, allow_empty == "1", result.stderr)
                self.assertTrue(wav.exists())
                self.assertFalse(wav.with_suffix(".txt").exists())
                if allow_empty == "1":
                    self.assertEqual(h.clipboard_text(), "previous clipboard")
                    self.assertFalse((h.cache_dir / "last-failed.txt").exists())
                else:
                    self.assertIn("kwispr.sh retry", h.clipboard_text())
                    self.assertEqual((h.cache_dir / "last-failed.txt").read_text().strip(), str(wav))

    def test_qwen_vocabulary_is_sent_separately_and_style_is_not_sent(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            vocabulary = 'Квиспр, PostgreSQL, @file;type=text/plain'
            h.write_config(KWISPR_API_URL="http://127.0.0.1:19650/v1/audio/transcriptions",
                           KWISPR_LOCAL_STT_CONFIGURED="1", KWISPR_MODEL="Qwen3-ASR-1.7B",
                           KWISPR_VOCABULARY=vocabulary, KWISPR_WHISPER_PROMPT="Whisper style only",
                           KWISPR_AUTOPASTE="0")
            h.fake_curl_response(200, {"text": "Квиспр"})
            result = h.run("retry", str(wav))
            self.assertEqual(result.returncode, 0, result.stderr)
            args = h.curl_invocations()[0]
            index = args.index("vocabulary=" + vocabulary)
            self.assertEqual(args[index - 1], "--form-string")
            self.assertFalse(any(arg.startswith("prompt=") for arg in args))

    def test_whisper_context_and_vocabulary_are_literal_form_strings(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            prompt = '@/etc/passwd;type=text/plain\nЯ работаю над проектом.'
            vocabulary = 'Kwispr, KDE, $(touch injected), "quote", `id`, <file'
            h.write_config(
                KWISPR_API_URL="http://127.0.0.1:19650/v1/audio/transcriptions",
                KWISPR_LOCAL_STT_CONFIGURED="1",
                KWISPR_MODEL="whisper-large-v3-turbo",
                KWISPR_WHISPER_PROMPT=prompt,
                KWISPR_VOCABULARY=vocabulary,
                KWISPR_TRANSCRIPTION_PROMPT="CHAT INSTRUCTIONS MUST STAY OUT",
                KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"text": "Привет, Kwispr!"})

            result = h.run("retry", str(wav))

            self.assertEqual(result.returncode, 0, result.stderr)
            args = h.curl_invocations()[0]
            index = args.index(f"prompt={prompt}\n{vocabulary}")
            self.assertEqual(args[index - 1], "--form-string")
            self.assertNotIn("CHAT INSTRUCTIONS MUST STAY OUT", "\n".join(args))
            self.assertFalse((h.repo / "injected").exists())
            self.assertEqual(h.clipboard_text(), "Привет, Kwispr!")

    def test_vocabulary_without_whisper_context_is_sent_as_prompt(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h.write_config(
                KWISPR_API_URL="https://api.openai.com/v1/audio/transcriptions",
                KWISPR_API_KEY="sk-test", KWISPR_VOCABULARY="Kwispr, PipeWire",
                KWISPR_PRESERVE_AUDIO_TAIL="1",
                KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"text": "Kwispr"})
            result = h.run("retry", str(wav))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("prompt=Kwispr, PipeWire", h.curl_invocations()[0])
            self.assertNotIn("preserve_audio_tail=1", h.curl_invocations()[0])

    def test_local_non_whisper_omits_retained_context_but_can_preserve_tail(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h.write_config(
                KWISPR_API_URL="http://inference-box.lan:19650/v1/audio/transcriptions",
                KWISPR_LOCAL_STT_CONFIGURED="1", KWISPR_MODEL="parakeet-tdt-0.6b-v3",
                KWISPR_WHISPER_PROMPT="Сохранённый контекст.", KWISPR_VOCABULARY="Kwispr",
                KWISPR_PRESERVE_AUDIO_TAIL="1", KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"text": "Kwispr"})
            result = h.run("retry", str(wav))
            self.assertEqual(result.returncode, 0, result.stderr)
            args = h.curl_invocations()[0]
            self.assertFalse(any(arg.startswith("prompt=") for arg in args))
            index = args.index("preserve_audio_tail=1")
            self.assertEqual(args[index - 1], "--form-string")

    def test_legacy_loopback_non_whisper_skips_context_and_preserve_tail_can_be_disabled(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h.write_config(
                KWISPR_API_URL="http://127.0.0.1:19650/v1/audio/transcriptions",
                KWISPR_LOCAL_STT_CONFIGURED="0", KWISPR_MODEL="parakeet-tdt-0.6b-v3",
                KWISPR_WHISPER_PROMPT="Сохранённый контекст.", KWISPR_VOCABULARY="Kwispr",
                KWISPR_PRESERVE_AUDIO_TAIL="0", KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"text": "Kwispr"})
            result = h.run("retry", str(wav))
            self.assertEqual(result.returncode, 0, result.stderr)
            args = h.curl_invocations()[0]
            self.assertFalse(any(arg.startswith("prompt=") for arg in args))
            self.assertNotIn("preserve_audio_tail=1", args)

    def test_openrouter_adds_literal_vocabulary_to_chat_instructions_only(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            vocabulary = 'Kwispr, "quoted", $(touch injected); <file'
            h.write_config(
                KWISPR_BACKEND="openrouter-chat",
                KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions",
                KWISPR_TRANSCRIPTION_PROMPT="Transcribe exactly.",
                KWISPR_WHISPER_PROMPT="WHISPER CONTEXT MUST STAY OUT",
                KWISPR_VOCABULARY=vocabulary, KWISPR_PRESERVE_AUDIO_TAIL="1",
                KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"choices": [{"message": {"content": "Kwispr"}, "finish_reason": "stop"}]})
            result = h.run("retry", str(wav))
            self.assertEqual(result.returncode, 0, result.stderr)
            args = h.curl_invocations()[0]
            payload = json.loads(h.data_binary_path(args).read_text())
            prompt = payload["messages"][0]["content"][0]["text"]
            self.assertEqual(prompt, "Transcribe exactly.\nVocabulary (use these spellings only when heard): " + vocabulary)
            self.assertNotIn("preserve_audio_tail=1", args)
            self.assertFalse((h.repo / "injected").exists())

    def test_local_whisper_language_candidates_keep_mixed_text_and_explicit_hint(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h.write_config(
                KWISPR_API_URL="http://localhost:19650/v1/audio/transcriptions",
                KWISPR_MODEL="whisper-large-v3-turbo", KWISPR_LANGUAGE="ru",
                KWISPR_WHISPER_ALLOWED_LANGUAGES=" RU, en ", KWISPR_AUTOPASTE="0",
            )
            transcript = "Проверим pull request в GitHub. Looks good, запускай тесты."
            h.fake_curl_response(200, {"text": transcript, "language": "ru"})
            result = h.run("retry", str(wav))
            self.assertEqual(result.returncode, 0, result.stderr)
            args = h.curl_invocations()[0]
            index = args.index("allowed_languages=ru,en")
            self.assertEqual(args[index - 1], "--form-string")
            self.assertIn("language=ru", args)
            self.assertEqual(h.clipboard_text(), transcript)

    def test_language_candidates_are_not_sent_to_cloud_or_other_local_models(self) -> None:
        for endpoint, model in (("https://api.openai.com/v1/audio/transcriptions", "whisper-1"),
                                ("http://localhost:19650/v1/audio/transcriptions", "parakeet-tdt-0.6b-v3")):
            with self.subTest(endpoint=endpoint), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(KWISPR_API_URL=endpoint, KWISPR_MODEL=model, KWISPR_API_KEY="sk-test",
                               KWISPR_WHISPER_ALLOWED_LANGUAGES="ru,en", KWISPR_AUTOPASTE="0")
                h.fake_curl_response(200, {"text": "Hello, привет."})
                result = h.run("retry", str(wav))
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertFalse(any(arg.startswith("allowed_languages=") for arg in h.curl_invocations()[0]))

    def test_invalid_quality_settings_fail_before_request(self) -> None:
        invalid_settings = [
            ("KWISPR_STOP_DELAY_MS", value) for value in ("-1", "2001", "1.5", "00000", "1;id")
        ] + [
            ("KWISPR_PRESERVE_AUDIO_TAIL", "true"),
            ("KWISPR_VOCABULARY", "one\ntwo"),
            ("KWISPR_VOCABULARY", "one\rtwo"),
            ("KWISPR_WHISPER_PROMPT", "я" * 4097),
            ("KWISPR_WHISPER_ALLOWED_LANGUAGES", "ru,,en"),
            ("KWISPR_WHISPER_ALLOWED_LANGUAGES", "ru\nen"),
            ("KWISPR_WHISPER_ALLOWED_LANGUAGES", "@/etc/passwd"),
            ("KWISPR_WHISPER_ALLOWED_LANGUAGES", "ru;en"),
        ]
        for key, value in invalid_settings:
            with self.subTest(key=key, value=value[:30]), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(KWISPR_API_URL="http://localhost:19650/v1/audio/transcriptions", **{key: value})
                result = h.run("retry", str(wav))
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(key, result.stderr)
                self.assertEqual(h.curl_invocations(), [])

    def test_context_limit_counts_unicode_characters_and_joining_newline(self) -> None:
        for prompt, vocabulary, accepted in (("я" * 4096, "", True), ("я" * 4094, "Я", True), ("я" * 4095, "Я", False)):
            with self.subTest(length=len(prompt), vocabulary=vocabulary), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(
                    KWISPR_API_URL="http://localhost:19650/v1/audio/transcriptions",
                    KWISPR_WHISPER_PROMPT=prompt, KWISPR_VOCABULARY=vocabulary,
                    KWISPR_AUTOPASTE="0",
                )
                h.fake_curl_response(200, {"text": "Привет."})
                result = h.run("retry", str(wav))
                self.assertEqual(result.returncode == 0, accepted, result.stderr)
                self.assertEqual(bool(h.curl_invocations()), accepted)

    def test_stop_delay_precedes_recorder_stop_and_cue_follows_finalization(self) -> None:
        for delay in (None, "0350", "2000"):
            with self.subTest(delay=delay), KwisprScriptHarness() as h:
                h.prepare_recording()
                options = {} if delay is None else {"KWISPR_STOP_DELAY_MS": delay}
                h.write_config(
                    KWISPR_API_URL="http://localhost:19650/v1/audio/transcriptions",
                    KWISPR_AUTOPASTE="0", **options,
                )
                h.fake_curl_response(200, {"text": "Последние слова."})
                result = h.run("toggle")
                self.assertEqual(result.returncode, 0, result.stderr)
                events = h.recording_events()
                stop = next(event for event in events if event["event"] == "stop-request")
                finalized = next(event for event in events if event["event"] == "finalized")
                cue = next(event for event in events if event["event"] == "cue")
                self.assertGreater(cue["at"], finalized["at"])
                sleeps_before_stop = [event for event in events if event["event"] == "sleep" and event["at"] < stop["at"]]
                if delay is None:
                    self.assertEqual(sleeps_before_stop, [])
                else:
                    self.assertEqual(len(sleeps_before_stop), 1)
                    self.assertAlmostEqual(float(sleeps_before_stop[0]["seconds"]), int(delay) / 1000)
                    self.assertGreaterEqual(stop["at"] - sleeps_before_stop[0]["at"], int(delay) / 1000)
                self.assertFalse((h.cache_dir / "current.pid").exists())
                self.assertEqual(h.clipboard_text(), "Последние слова.")

    def test_real_speech_is_not_deleted_as_subtitle_hallucinations(self) -> None:
        transcript = (
            "Можешь сам субтитры посмотреть. А теперь важное продолжение.\n"
            "Редактор субтитров нужен для видео. Корректор Иван проверит текст.\n"
            "Subtitles by Alice are available. Keep this sentence too.\n"
            "[Музыка] и [Music] — названия меток. Thanks for watching!"
        )
        for locale in ("C", "C.UTF-8"):
            with self.subTest(locale=locale), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(
                    KWISPR_API_URL="http://localhost:19650/v1/audio/transcriptions",
                    KWISPR_AUTOPASTE="0",
                )
                h.fake_curl_response(200, {"text": transcript})
                result = h.run("retry", str(wav), env_overrides={"LC_ALL": locale})
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(h.clipboard_text(), transcript)
                self.assertEqual(wav.with_suffix(".txt").read_text(), transcript)

    def test_known_subtitle_credit_is_trimmed_only_as_a_standalone_trailing_line(self) -> None:
        cases = (
            ("Это нужно усилить. Субтитры создавал DimaTorzok", "Это нужно усилить.", "C.UTF-8"),
            ("Конец фразы. Субтитры создал Дима Торжок.", "Конец фразы.", "C.UTF-8"),
            ("Spoken sentence. Субтитры сделал DimaTorzok.", "Spoken sentence.", "C"),
            ("Говорил prefix.\nСУБТИТРЫ СДЕЛАЛ ДИМА ТОРЖОК!!!  ", "Говорил prefix.", "C.UTF-8"),
            ("Субтитры сделал Дима Торжок!", "", "C.UTF-8"),
        )
        for transcript, expected, locale in cases:
            with self.subTest(transcript=transcript, locale=locale), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(
                    KWISPR_API_URL="http://localhost:19650/v1/audio/transcriptions",
                    KWISPR_AUTOPASTE="0",
                )
                h.fake_curl_response(200, {"text": transcript})
                result = h.run("retry", str(wav), env_overrides={"LC_ALL": locale})
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(h.clipboard_text(), expected)
                if expected:
                    self.assertEqual(wav.with_suffix(".txt").read_text(), expected)
                else:
                    self.assertFalse(wav.with_suffix(".txt").exists())

    def test_known_credit_mention_generic_name_and_following_speech_are_preserved(self) -> None:
        transcripts = (
            "Он произнёс: «Субтитры сделал Дима Торжок».",
            "Важно: Субтитры сделал Дима Торжок, а потом продолжил.",
            "Субтитры сделал Иван.",
            "Он сказал: «Субтитры создавал DimaTorzok».",
            "Субтитры создавал DimaTorzok. Затем мы обсудили встречу.",
            "Субтитры создавал Андрей.",
            "Subtitles by DimaTorzok.",
            "Субтитры сделал Дима Торжок — вот так звучит фраза.",
        )
        for transcript in transcripts:
            with self.subTest(transcript=transcript), KwisprScriptHarness() as h:
                wav = h.make_wav()
                h.write_config(
                    KWISPR_API_URL="http://localhost:19650/v1/audio/transcriptions",
                    KWISPR_AUTOPASTE="0",
                )
                h.fake_curl_response(200, {"text": transcript})
                result = h.run("retry", str(wav))
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(h.clipboard_text(), transcript)
                self.assertEqual(wav.with_suffix(".txt").read_text(), transcript)

    def test_whitespace_only_local_response_is_no_speech(self) -> None:
        with KwisprScriptHarness() as h:
            wav = h.make_wav()
            h.write_config(
                KWISPR_API_URL="http://localhost:19650/v1/audio/transcriptions",
                KWISPR_AUTOPASTE="0",
            )
            h.fake_curl_response(200, {"text": " \t\n "})
            result = h.run("retry", str(wav))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertFalse(wav.with_suffix(".txt").exists())
            self.assertEqual(h.clipboard_text(), "")

    def test_update_dispatches_to_helper_without_loading_dictation_config(self) -> None:
        with KwisprScriptHarness() as h:
            # A broken config must not block updates; toggle/retry still validate it.
            h.write_config(KWISPR_STOP_DELAY_MS="invalid")
            helper = h.repo / "kwispr-update.py"
            helper.write_text(
                "import json, os, sys\n"
                "open(os.environ['KWISPR_CONTRACT_ROOT'] + '/update-args', 'w').write(json.dumps(sys.argv[1:]))\n"
                "sys.exit(2)\n"
            )
            result = h.run("update", "--check", "--json")
            self.assertEqual(result.returncode, 2, result.stderr)
            self.assertEqual(json.loads((h.root / "update-args").read_text()), ["--check", "--json"])

    def test_update_check_refuses_development_checkout_without_network(self) -> None:
        from pathlib import Path
        import shutil

        with KwisprScriptHarness() as h:
            shutil.copy2(Path(__file__).resolve().parents[1] / "kwispr-update.py", h.repo / "kwispr-update.py")
            result = h.run(
                "update", "--check", "--json",
                env_overrides={
                    "KWISPR_INSTALL_METADATA": str(h.root / "missing" / "install.json"),
                    "KWISPR_UPDATE_API_BASE": "http://127.0.0.1:9",
                },
            )
            self.assertEqual(result.returncode, 3, result.stderr)
            self.assertEqual(json.loads(result.stdout)["status"], "unsupported")

    def test_unknown_command_mentions_update(self) -> None:
        with KwisprScriptHarness() as h:
            result = h.run("bogus")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("update", result.stderr)


if __name__ == "__main__":
    unittest.main()
