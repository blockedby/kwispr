#!/usr/bin/env bash
# Voice dictation: toggle recording, transcribe via OpenAI Whisper, put in clipboard
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
XDG_CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
XDG_CACHE_HOME="${XDG_CACHE_HOME:-$HOME/.cache}"
CACHE_DIR="$XDG_CACHE_HOME/kwispr"
PID_FILE="$CACHE_DIR/current.pid"
WAV_POINTER="$CACHE_DIR/current.path"
FIFO_PATH="$CACHE_DIR/ffmpeg.fifo"
NOTIFY_ID_FILE="$CACHE_DIR/notify.id"
LAST_FAILED="$CACHE_DIR/last-failed.txt"
TOGGLE_LOCK="$CACHE_DIR/toggle.lock"
CONFIG_FILE="${KWISPR_CONFIG_FILE:-$XDG_CONFIG_HOME/kwispr/config.env}"
LEGACY_ENV_FILE="$SCRIPT_DIR/.env"
ACTIVE_CONFIG_FILE="$CONFIG_FILE"

# Minimum wav size to attempt transcription (bytes)
# 16kHz * 16bit * 1ch = 32000 B/s; 32 KB ≈ 1s of audio
# Whisper produces garbage / subtitle hallucinations on <1s audio.
MIN_WAV_BYTES=32768

# Default sound cues — generated tones in sounds/ (start=high pips,
# stop=low pups, ready=ascending ding-dong). Override in the UI or config.
: "${KWISPR_SOUND_START:=$SCRIPT_DIR/sounds/start.wav}"
: "${KWISPR_SOUND_STOP:=$SCRIPT_DIR/sounds/stop.wav}"
: "${KWISPR_SOUND_READY:=$SCRIPT_DIR/sounds/ready.wav}"

mkdir -p "$CACHE_DIR"

# -----------------------------------------------------------------------------
# Helpers
# -----------------------------------------------------------------------------

notify() {
  local title="$1" body="${2:-}"
  notify-send -a "kwispr" -t 5000 "$title" "$body" 2>/dev/null || true
}

# Persistent status bubble that survives across script runs.
# Holds one notification ID in $NOTIFY_ID_FILE and keeps replacing it so the
# user sees a single plate transforming through stages instead of stacked toasts.
status() {
  local title="$1" timeout="${2:-0}"  # 0 = no expiry
  local prev_id id
  prev_id="$(cat "$NOTIFY_ID_FILE" 2>/dev/null || echo 0)"
  local args=(-a "kwispr" -t "$timeout" -p "$title")
  if [[ "$prev_id" -gt 0 ]]; then
    args+=(-r "$prev_id")
  fi
  id="$(notify-send "${args[@]}" 2>/dev/null || echo 0)"
  if [[ "$id" -gt 0 ]]; then
    echo "$id" > "$NOTIFY_ID_FILE"
  fi
}

status_clear() {
  rm -f "$NOTIFY_ID_FILE"
}

# Play a short sound cue asynchronously (doesn't block script).
# Silent fallback if paplay/file missing or sounds disabled.
play_cue() {
  [[ "${KWISPR_SOUNDS:-1}" == "1" ]] || return 0
  local file="$1"
  [[ -f "$file" ]] || return 0
  command -v paplay >/dev/null 2>&1 || return 0
  paplay "$file" >/dev/null 2>&1 &
  disown
}

copy_text() {
  if command -v wl-copy >/dev/null 2>&1; then
    wl-copy
  elif command -v qdbus6 >/dev/null 2>&1 && qdbus6 org.kde.klipper /klipper >/dev/null 2>&1; then
    local text
    text="$(cat)"
    qdbus6 org.kde.klipper /klipper org.kde.klipper.klipper.setClipboardContents "$text" >/dev/null
  else
    return 1
  fi
}

die() {
  notify "❌ kwispr error" "$1"
  echo "ERROR: $1" >&2
  exit 1
}

load_env() {
  # XDG config is authoritative. A repository-local .env remains a read-only
  # compatibility fallback so existing checkouts continue to work while the
  # installer/UI migrate settings out of the source tree.
  ACTIVE_CONFIG_FILE="$CONFIG_FILE"
  if [[ ! -f "$ACTIVE_CONFIG_FILE" && -f "$LEGACY_ENV_FILE" ]]; then
    ACTIVE_CONFIG_FILE="$LEGACY_ENV_FILE"
  fi

  if [[ -f "$ACTIVE_CONFIG_FILE" ]]; then
    set -a
    # This file is created mode 0600 by Kwispr's settings UI/installer.
    # shellcheck disable=SC1090
    source "$ACTIVE_CONFIG_FILE"
    set +a
  fi

  : "${KWISPR_BACKEND:=openai-transcriptions}"
  : "${KWISPR_API_URL:=https://api.openai.com/v1/audio/transcriptions}"
  : "${KWISPR_LOCAL_STT_CONFIGURED:=0}"
  : "${KWISPR_MODEL:=whisper-1}"
  : "${KWISPR_AUDIO_FORMAT:=wav}"
  : "${KWISPR_PULSE_SOURCE:=default}"
  : "${KWISPR_TRANSCRIPTION_PROMPT:=Transcribe this audio exactly as spoken. The speech may be Russian, English, or mixed. Do not translate. Return only the transcript.}"
  : "${KWISPR_CHAT_MAX_TOKENS:=}"
  : "${KWISPR_CHAT_REASONING_EFFORT:=}"
  : "${KWISPR_CHAT_ALLOW_EMPTY:=0}"
  : "${KWISPR_WHISPER_PROMPT:=}"
  : "${KWISPR_WHISPER_ALLOWED_LANGUAGES:=}"
  : "${KWISPR_VOCABULARY:=}"
  : "${KWISPR_STOP_DELAY_MS:=0}"
  : "${KWISPR_PRESERVE_AUDIO_TAIL:=0}"
  : "${KWISPR_STT_MAX_ATTEMPTS:=3}"

  # These settings are opt-in; keep the existing request/recording defaults.
  [[ "$KWISPR_STOP_DELAY_MS" =~ ^[0-9]{1,4}$ ]] \
    && (( 10#$KWISPR_STOP_DELAY_MS <= 2000 )) \
    || die "KWISPR_STOP_DELAY_MS must be an integer from 0 to 2000"
  KWISPR_STOP_DELAY_MS=$((10#$KWISPR_STOP_DELAY_MS))
  [[ "$KWISPR_PRESERVE_AUDIO_TAIL" == "0" || "$KWISPR_PRESERVE_AUDIO_TAIL" == "1" ]] \
    || die "KWISPR_PRESERVE_AUDIO_TAIL must be 0 or 1"
  [[ "$KWISPR_STT_MAX_ATTEMPTS" =~ ^[1-5]$ ]] \
    || die "KWISPR_STT_MAX_ATTEMPTS must be an integer from 1 to 5"
  [[ "$KWISPR_VOCABULARY" != *$'\n'* && "$KWISPR_VOCABULARY" != *$'\r'* ]] \
    || die "KWISPR_VOCABULARY must be a single line of comma-separated terms"
  if [[ "$KWISPR_BACKEND" == "openrouter-chat" ]]; then
    [[ -z "$KWISPR_CHAT_MAX_TOKENS" || ( "$KWISPR_CHAT_MAX_TOKENS" =~ ^[1-9][0-9]{0,4}$ && "$KWISPR_CHAT_MAX_TOKENS" -le 32768 ) ]] \
      || die "KWISPR_CHAT_MAX_TOKENS must be empty or an integer from 1 to 32768"
    [[ -z "$KWISPR_CHAT_REASONING_EFFORT" || "$KWISPR_CHAT_REASONING_EFFORT" =~ ^(minimal|low|medium|high)$ ]] \
      || die "KWISPR_CHAT_REASONING_EFFORT must be empty, minimal, low, medium, or high"
    [[ "$KWISPR_CHAT_ALLOW_EMPTY" == "0" || "$KWISPR_CHAT_ALLOW_EMPTY" == "1" ]] \
      || die "KWISPR_CHAT_ALLOW_EMPTY must be 0 or 1"
  fi
  # Restrict only automatic language selection, never the transcript's words.
  # The local runtime validates these codes against Whisper's language table.
  KWISPR_WHISPER_ALLOWED_LANGUAGES="${KWISPR_WHISPER_ALLOWED_LANGUAGES,,}"
  KWISPR_WHISPER_ALLOWED_LANGUAGES="${KWISPR_WHISPER_ALLOWED_LANGUAGES// /}"
  [[ ${#KWISPR_WHISPER_ALLOWED_LANGUAGES} -le 1024 && ( -z "$KWISPR_WHISPER_ALLOWED_LANGUAGES" || "$KWISPR_WHISPER_ALLOWED_LANGUAGES" =~ ^[a-z]{2,3}(-[a-z0-9]{1,8})*(,[a-z]{2,3}(-[a-z0-9]{1,8})*)*$ ) ]] \
    || die "KWISPR_WHISPER_ALLOWED_LANGUAGES must be empty or comma-separated language codes, such as ru,en"
  local whisper_context
  whisper_context="$(transcription_context)"
  [[ "$(printf '%s' "$whisper_context" | jq -Rs 'length')" -le 4096 ]] \
    || die "KWISPR_WHISPER_PROMPT and KWISPR_VOCABULARY must total at most 4096 characters"

  # Backward compatibility: keep OPENAI_API_KEY working, but allow custom
  # OpenAI-compatible backends (OpenRouter, LocalAI, local Whisper servers)
  # to use KWISPR_API_KEY instead.
  if [[ -z "${KWISPR_API_KEY:-}" && -n "${OPENAI_API_KEY:-}" ]]; then
    KWISPR_API_KEY="$OPENAI_API_KEY"
  fi

  if [[ "$KWISPR_API_URL" == "https://api.openai.com/"* ]]; then
    [[ -n "${KWISPR_API_KEY:-}" && "$KWISPR_API_KEY" != "sk-REPLACE_ME" ]] \
      || die "Open Kwispr Settings and configure an API key (config: $CONFIG_FILE)"
  fi
}

transcription_context() {
  # Whisper prompts are example transcript/context, not chat instructions.
  printf '%s' "$KWISPR_WHISPER_PROMPT"
  if [[ -n "$KWISPR_VOCABULARY" ]]; then
    [[ -z "$KWISPR_WHISPER_PROMPT" ]] || printf '\n'
    printf '%s' "$KWISPR_VOCABULARY"
  fi
}

is_local_stt() {
  [[ "$KWISPR_LOCAL_STT_CONFIGURED" == "1" \
     || "$KWISPR_API_URL" == http://127.0.0.1:* \
     || "$KWISPR_API_URL" == http://localhost:* ]]
}

rotate_cache() {
  find "$CACHE_DIR" -maxdepth 1 \( -name '*.wav' -o -name '*.txt' \) -mtime +30 -delete 2>/dev/null || true
}

# -----------------------------------------------------------------------------
# Recording control
# -----------------------------------------------------------------------------

is_recording() {
  [[ -f "$PID_FILE" ]] && kill -0 "$(sed -n 1p "$PID_FILE")" 2>/dev/null
}

start_recording() {
  local ts wav source
  ts="$(date +%Y-%m-%d_%H-%M-%S)"
  wav="$CACHE_DIR/$ts.wav"
  echo "$wav" > "$WAV_POINTER"

  # ffmpeg needs writable stdin to accept 'q' for graceful shutdown — that's
  # the only reliable way to make it flush buffers and close the WAV trailer.
  # SIGTERM/SIGINT can leave the WAV file empty (no trailer). A FIFO keeps
  # ffmpeg's stdin open across our script's exit.
  rm -f "$FIFO_PATH"
  mkfifo "$FIFO_PATH"

  # Open FIFO for writing in the background and keep it open by holding
  # a sleep on the write side. When we want to stop, we'll write 'q' to it
  # and then kill the holder so the FIFO closes.
  ( exec 3>"$FIFO_PATH"; sleep 86400 ) &
  local holder=$!
  # Small delay to ensure the writer is open before ffmpeg reads
  sleep 0.05

  # PulseAudio's symbolic default source is @DEFAULT_SOURCE@. Passing the
  # literal "default" can be interpreted as a nonexistent device by FFmpeg.
  source="$KWISPR_PULSE_SOURCE"
  [[ "$source" != "default" ]] || source="@DEFAULT_SOURCE@"
  ffmpeg -hide_banner -loglevel error \
    -f pulse -i "$source" \
    -ar 16000 -ac 1 \
    "$wav" < "$FIFO_PATH" > /dev/null 2> "$CACHE_DIR/recording-error.log" &
  local ffpid=$!

  printf '%s\n%s\n' "$ffpid" "$holder" > "$PID_FILE"

  # Do not announce a recording that failed to open its input. Keep the
  # diagnostic available after the launcher exits.
  sleep 0.3
  if ! kill -0 "$ffpid" 2>/dev/null; then
    wait "$ffpid" 2>/dev/null || true
    kill "$holder" 2>/dev/null || true
    rm -f "$PID_FILE" "$WAV_POINTER" "$FIFO_PATH"
    status "❌ Recording failed" 5000
    die "Could not start microphone recording. See $CACHE_DIR/recording-error.log"
  fi

  play_cue "$KWISPR_SOUND_START"
  status "🎙 Listening"
}

stop_recording() {
  local ffpid holder wav
  ffpid="$(sed -n 1p "$PID_FILE")"
  holder="$(sed -n 2p "$PID_FILE")"
  wav="$(cat "$WAV_POINTER")"

  status "⏳ Processing"

  # Allow the microphone/server capture buffer to deliver the final syllable
  # before closing the recording. The default remains an immediate stop.
  if (( KWISPR_STOP_DELAY_MS > 0 )); then
    local stop_delay
    printf -v stop_delay '%d.%03d' "$((KWISPR_STOP_DELAY_MS / 1000))" "$((KWISPR_STOP_DELAY_MS % 1000))"
    sleep "$stop_delay"
  fi

  # Send 'q' to ffmpeg via the FIFO — this triggers its graceful shutdown
  # path which flushes the WAV header + data. Then kill the FIFO holder
  # so ffmpeg sees stdin EOF and exits.
  printf 'q' > "$FIFO_PATH" 2>/dev/null || true
  kill "$holder" 2>/dev/null || true

  # Wait up to 5s for ffmpeg to finish writing
  local waited=0
  while kill -0 "$ffpid" 2>/dev/null && [[ $waited -lt 25 ]]; do
    sleep 0.2
    waited=$((waited + 1))
  done

  # Still alive after 5s — force kill (rare)
  if kill -0 "$ffpid" 2>/dev/null; then
    kill -KILL "$ffpid" 2>/dev/null || true
    sleep 0.3
  fi

  # Never record our own stop cue (including during the optional delay).
  play_cue "$KWISPR_SOUND_STOP"
  rm -f "$PID_FILE" "$WAV_POINTER" "$FIFO_PATH"
  echo "$wav"
}

# -----------------------------------------------------------------------------
# Transcription
# -----------------------------------------------------------------------------

trim_known_subtitle_credit_tail() {
  local text="$1"
  local suffix_pattern='(Субтитры[[:blank:]]+(сделал|создал|создавал)[[:blank:]]+(DimaTorzok|Дима[[:blank:]]+Торжок)|Продолжение[[:blank:]]+следует)[.!?,;:…]*[[:space:]]*$'
  local suffix prefix trimmed_prefix separator
  local restore_nocase=0

  if ! shopt -q nocasematch; then
    shopt -s nocasematch
    restore_nocase=1
  fi
  if [[ "$text" =~ $suffix_pattern ]]; then
    suffix="${BASH_REMATCH[0]}"
    prefix="${text:0:${#text}-${#suffix}}"
    trimmed_prefix="${prefix%"${prefix##*[![:space:]]}"}"
    separator="${prefix:${#trimmed_prefix}}"
    # The marker must be a standalone final sentence/line. This leaves quoted
    # or discussed mentions, generic subtitle references, and following speech.
    if [[ -z "$trimmed_prefix" || "$separator" == *$'\n'* || "$separator" == *$'\r'* || "$trimmed_prefix" =~ [.!?…]$ ]]; then
      text="$trimmed_prefix"
    fi
  fi
  if (( restore_nocase )); then
    shopt -u nocasematch
  fi
  printf '%s' "$text"
}

# Write an OpenRouter chat request with inline audio to $3.
build_openrouter_request() {
  local audio="$1" format="$2" out="$3" audio_b64 chat_prompt
  chat_prompt="$KWISPR_TRANSCRIPTION_PROMPT"
  if [[ -n "$KWISPR_VOCABULARY" ]]; then
    chat_prompt+=$'\nVocabulary (use these spellings only when heard): '
    chat_prompt+="$KWISPR_VOCABULARY"
  fi
  local tmp_out
  audio_b64="$(mktemp)"
  tmp_out="$(mktemp)"
  if ! base64 -w0 "$audio" > "$audio_b64" || ! jq -n \
    --arg model "$KWISPR_MODEL" \
    --arg prompt "$chat_prompt" \
    --arg format "$format" \
    --argjson max_tokens "${KWISPR_CHAT_MAX_TOKENS:-null}" \
    --arg reasoning_effort "$KWISPR_CHAT_REASONING_EFFORT" \
    --rawfile audio "$audio_b64" \
    '{model:$model,messages:[{role:"user",content:[{type:"text",text:$prompt},{type:"input_audio",input_audio:{data:$audio,format:$format}}]}]}
     + (if $max_tokens == null then {} else {max_tokens:$max_tokens} end)
     + (if $reasoning_effort == "" then {} else {reasoning:{effort:$reasoning_effort}} end)' \
    > "$tmp_out"; then
    # Keep any previous request intact when a rebuild fails.
    rm -f "$audio_b64" "$tmp_out"
    return 1
  fi
  rm -f "$audio_b64"
  mv -f "$tmp_out" "$out"
}

# Speech-quality mono MP3: roughly 5x smaller than 16 kHz PCM WAV.
compress_audio_mp3() {
  local src="$1" dst="$2"
  command -v ffmpeg >/dev/null 2>&1 || return 1
  ffmpeg -hide_banner -loglevel error -nostdin -y -i "$src" \
    -ac 1 -ar 16000 -c:a libmp3lame -b:a 48k "$dst" 2>/dev/null \
    && [[ -s "$dst" ]]
}

# Upstream providers (e.g. Alibaba behind OpenRouter) report failing to fetch
# large inline audio as HTTP 400 "Download multimodal file timed out".
is_provider_payload_timeout() {
  local code="$1" body_file="$2"
  [[ "$code" == "400" ]] || return 1
  jq -r '[.error.message?, .error.metadata.raw?] | map(strings) | join("\n")' \
    "$body_file" 2>/dev/null | grep -qiE 'timed out|timeout'
}

# Connection failures, rate limits and server errors are worth another
# attempt. A client-side --max-time expiry (curl exit 28) is not: the request
# may still be processed and billed upstream, and three 120s waits would keep
# the toggle lock busy for minutes.
is_retryable_failure() {
  local code="$1" curl_rc="$2"
  case "$code" in
    000) [[ "$curl_rc" != "28" ]] ;;
    408|429|5??) return 0 ;;
    *) return 1 ;;
  esac
}

transcribe() {
  local wav="$1"
  local txt="${wav%.wav}.txt"

  # Short recordings produce empty/garbage transcripts and waste an API call.
  # Also the wav may be zero bytes if ffmpeg was killed before writing header.
  local size
  size="$(stat -c%s "$wav" 2>/dev/null || echo 0)"
  if [[ "$size" -lt "$MIN_WAV_BYTES" ]]; then
    rm -f "$wav"
    status "⚠ Too short" 3000
    status_clear
    return 1
  fi

  local http_code response curl_args
  response="$(mktemp)"

  curl_args=(
    -sS -w '%{http_code}' -o "$response"
    --max-time 120
    "$KWISPR_API_URL"
  )
  # Add auth only when configured. Local OpenAI-compatible servers often do
  # not require a bearer token.
  if [[ -n "${KWISPR_API_KEY:-}" && "$KWISPR_API_KEY" != "sk-REPLACE_ME" ]]; then
    curl_args+=(-H "Authorization: Bearer $KWISPR_API_KEY")
  fi
  # Optional OpenRouter leaderboard/app headers.
  if [[ -n "${KWISPR_HTTP_REFERER:-}" ]]; then
    curl_args+=(-H "HTTP-Referer: $KWISPR_HTTP_REFERER")
  fi
  if [[ -n "${KWISPR_APP_TITLE:-}" ]]; then
    curl_args+=(-H "X-Title: $KWISPR_APP_TITLE")
  fi

  local request_json="" compressed_audio=""
  case "$KWISPR_BACKEND" in
    openai-transcriptions)
      # Keep prompts opt-in: bilingual instructions can cause Whisper to
      # translate instead of transcribing. This context is separate from the
      # chat instructions used by OpenRouter below.
      # temperature=0 for deterministic output.
      curl_args+=(
        -F "model=$KWISPR_MODEL"
        -F response_format=json
        -F temperature=0
        -F file=@"$wav"
      )
      local whisper_context
      whisper_context="$(transcription_context)"
      if [[ -n "$whisper_context" ]] && { ! is_local_stt || [[ "$KWISPR_MODEL" == whisper* ]]; }; then
        # --form-string prevents @, < and ;type= in user text from being
        # interpreted by curl as file uploads or multipart attributes.
        curl_args+=(--form-string "prompt=$whisper_context")
      fi
      if [[ -n "$KWISPR_VOCABULARY" && "${KWISPR_MODEL,,}" == qwen3-asr* ]] && is_local_stt; then
        curl_args+=(--form-string "vocabulary=$KWISPR_VOCABULARY")
      fi
      if [[ "$KWISPR_PRESERVE_AUDIO_TAIL" == "1" ]] && is_local_stt; then
        curl_args+=(--form-string preserve_audio_tail=1)
      fi
      if [[ -n "$KWISPR_WHISPER_ALLOWED_LANGUAGES" && "$KWISPR_MODEL" == whisper* ]] && is_local_stt; then
        curl_args+=(--form-string "allowed_languages=$KWISPR_WHISPER_ALLOWED_LANGUAGES")
      fi
      # Optional: force language if KWISPR_LANGUAGE is configured.
      if [[ -n "${KWISPR_LANGUAGE:-}" ]]; then
        curl_args+=(-F "language=$KWISPR_LANGUAGE")
      fi
      ;;
    openrouter-chat)
      request_json="$(mktemp)"
      if ! build_openrouter_request "$wav" "$KWISPR_AUDIO_FORMAT" "$request_json"; then
        rm -f "$response" "$request_json"
        status "❌ Could not build request" 5000
        status_clear
        return 1
      fi
      curl_args+=(
        -H "Content-Type: application/json"
        --data-binary "@$request_json"
      )
      ;;
    *)
      rm -f "$response"
      die "Unknown KWISPR_BACKEND: $KWISPR_BACKEND"
      ;;
  esac

  # Retry transient failures (KWISPR_STT_MAX_ATTEMPTS, 1 disables retries).
  # Large inline audio can make the upstream provider fail with HTTP 400
  # "Download multimodal file timed out"; resending the same WAV keeps
  # failing, so that case is retried only with a much smaller MP3.
  local attempt=1 max_attempts="$KWISPR_STT_MAX_ATTEMPTS" curl_rc
  while :; do
    : > "$response"
    curl_rc=0
    http_code="$(curl "${curl_args[@]}")" || curl_rc=$?
    # curl can print a 2xx code and still fail mid-body (timeout, dropped
    # connection); treat any curl failure as a network error.
    if (( curl_rc != 0 )) || [[ ! "$http_code" =~ ^[0-9]{3}$ ]]; then
      http_code="000"
    fi
    [[ "$http_code" == "200" ]] && break
    (( attempt < max_attempts )) || break
    if [[ "$KWISPR_BACKEND" == "openrouter-chat" && -z "$compressed_audio" ]] \
      && is_provider_payload_timeout "$http_code" "$response"; then
      compressed_audio="$(mktemp --suffix=.mp3)"
      compress_audio_mp3 "$wav" "$compressed_audio" \
        && build_openrouter_request "$compressed_audio" mp3 "$request_json" \
        || break
    elif ! is_retryable_failure "$http_code" "$curl_rc"; then
      break
    fi
    echo "HTTP $http_code (attempt $attempt/$max_attempts): $(cat "$response" 2>/dev/null)" >&2
    status "⏳ Retrying ($((attempt + 1))/$max_attempts)"
    sleep "$attempt"
    attempt=$((attempt + 1))
  done
  [[ -n "$request_json" ]] && rm -f "$request_json"
  [[ -n "$compressed_audio" ]] && rm -f "$compressed_audio"

  if [[ "$http_code" != "200" ]]; then
    local retry_cmd="$SCRIPT_DIR/kwispr.sh retry \"$wav\""
    printf '%s\n' "$wav" > "$LAST_FAILED"
    echo -n "$retry_cmd" | copy_text || true
    local msg
    msg="$(cat "$response" 2>/dev/null || echo '')"
    rm -f "$response"
    status "❌ API $http_code" 5000
    status_clear
    echo "HTTP $http_code: $msg" >&2
    return 1
  fi

  local text
  case "$KWISPR_BACKEND" in
    openai-transcriptions) text="$(jq -r '.text // empty' "$response")" ;;
    openrouter-chat)
      if ! jq -e '.choices[0].finish_reason == "stop" and (.choices[0].message.content | type == "string")' "$response" >/dev/null 2>&1; then
        printf '%s\n' "$wav" > "$LAST_FAILED"
        rm -f "$response"
        status "❌ Incomplete transcript" 5000
        status_clear
        echo "OpenRouter transcript was incomplete or invalid; audio was kept." >&2
        return 1
      fi
      text="$(jq -r '.choices[0].message.content' "$response")"
      ;;
  esac
  rm -f "$response"

  text="$(trim_known_subtitle_credit_tail "$text")"

  # Keep model text intact apart from the known standalone terminal phrases above.
  # Broader subtitle/closing-phrase filters can delete real speech and its tail.
  if [[ -z "${text//[[:space:]]/}" ]]; then
    # Local VAD servers may intentionally return an empty transcript for
    # silence/no-speech audio. Treat that as a clean skip instead of an API
    # failure that pollutes last-failed.txt and the clipboard.
    if { [[ "$KWISPR_BACKEND" == "openai-transcriptions" ]] && is_local_stt; } \
      || { [[ "$KWISPR_BACKEND" == "openrouter-chat" && "$KWISPR_CHAT_ALLOW_EMPTY" == "1" ]]; }; then
      rm -f "$txt"
      if [[ "$KWISPR_BACKEND" == "openrouter-chat" ]]; then
        rm -f "$LAST_FAILED"
      fi
      status "⚠ No speech" 2000
      status_clear
      return 0
    fi
    local retry_cmd="$SCRIPT_DIR/kwispr.sh retry \"$wav\""
    printf '%s\n' "$wav" > "$LAST_FAILED"
    echo -n "$retry_cmd" | copy_text || true
    status "❌ Empty transcript" 5000
    status_clear
    return 1
  fi

  printf '%s' "$text" > "$txt"
  rm -f "$LAST_FAILED"
  if ! printf '%s' "$text" | copy_text; then
    status "❌ Clipboard unavailable" 5000
    status_clear
    return 1
  fi

  # Auto-paste via ydotool (Ctrl+V): works on Wayland via /dev/uinput,
  # independent of keyboard layout because we send raw keycodes for a
  # stable shortcut — the app pulls ru/en text straight from clipboard.
  # Falls back silently if ydotool unavailable or daemon not running.
  local pasted=0
  if [[ "${KWISPR_AUTOPASTE:-1}" == "1" ]] && command -v ydotool >/dev/null 2>&1; then
    # Give wl-copy a moment to register the clipboard offer with the compositor.
    sleep "${KWISPR_AUTOPASTE_DELAY:-0.30}"
    local paste_keys
    case "${KWISPR_PASTE_HOTKEY:-ctrl-v}" in
      ctrl-v)
        # 29 = LEFTCTRL, 47 = V
        paste_keys=(29:1 47:1 47:0 29:0)
        ;;
      ctrl-shift-v)
        # 29 = LEFTCTRL, 42 = LEFTSHIFT, 47 = V
        paste_keys=(29:1 42:1 47:1 47:0 42:0 29:0)
        ;;
      shift-insert)
        # 42 = LEFTSHIFT, 110 = INSERT. Often more layout-agnostic than Ctrl+V.
        paste_keys=(42:1 110:1 110:0 42:0)
        ;;
      *)
        paste_keys=(29:1 47:1 47:0 29:0)
        ;;
    esac
    if YDOTOOL_SOCKET=/run/user/$(id -u)/.ydotool_socket \
         ydotool key "${paste_keys[@]}" 2>/dev/null; then
      pasted=1
    fi
  fi

  play_cue "$KWISPR_SOUND_READY"
  if [[ "$pasted" == "1" ]]; then
    status "✅ Pasted" 2000
  else
    status "✅ Ready (in clipboard)" 3000
  fi
  status_clear
}

# -----------------------------------------------------------------------------
# Commands
# -----------------------------------------------------------------------------

cmd_toggle() {
  rotate_cache
  load_env

  # If transcription of the previous recording is still running, tell user
  # and bail out — no parallel sessions.
  if [[ -f "$TOGGLE_LOCK" ]] && kill -0 "$(cat "$TOGGLE_LOCK")" 2>/dev/null; then
    local lock_pid=$$
    if [[ "$(cat "$TOGGLE_LOCK")" != "$lock_pid" ]]; then
      notify "⏳ Busy"
      exit 0
    fi
  fi
  # Also bail if a previous recording's toast hasn't finished (prevents
  # stacking two persistent bubbles).
  echo $$ > "$TOGGLE_LOCK"
  trap 'rm -f "$TOGGLE_LOCK"' EXIT

  if is_recording; then
    local wav
    wav="$(stop_recording)"
    [[ -f "$wav" ]] || die "Recording disappeared: $wav"
    transcribe "$wav" || true
  else
    # Clean stale lock
    [[ -f "$PID_FILE" ]] && rm -f "$PID_FILE" "$WAV_POINTER"
    start_recording
    # Recording runs in background (ffmpeg), release toggle lock so next F5
    # can reach stop_recording. Transcription phase re-acquires its own lock.
    rm -f "$TOGGLE_LOCK"
    trap - EXIT
  fi
}

cmd_retry() {
  local wav="${1:-}"
  [[ -n "$wav" && -f "$wav" ]] || die "Usage: kwispr.sh retry <path/to.wav>"
  load_env
  transcribe "$wav"
}

cmd_update() {
  # Self-update needs no dictation config; the helper finds install.json itself.
  command -v python3 >/dev/null 2>&1 || { echo "ERROR: python3 is required for kwispr update" >&2; exit 1; }
  exec python3 "$SCRIPT_DIR/kwispr-update.py" "$@"
}

case "${1:-toggle}" in
  toggle) cmd_toggle ;;
  retry)  shift; cmd_retry "$@" ;;
  update) shift; cmd_update "$@" ;;
  *)      die "Unknown command: $1. Use: toggle | retry <wav> | update [--check|--yes]" ;;
esac
