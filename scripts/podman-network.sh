#!/usr/bin/env bash
# Shared by the source build wrappers. Podman forwards proxy environment
# variables, but the host's loopback address is not the container's loopback.
kwispr_podman_network_args() {
  podman_network_args=()
  case ${KWISPR_PODMAN_NETWORK:-auto} in
    host) podman_network_args=(--network=host); return ;;
    default) return ;;
    auto) ;;
    *) echo 'Invalid KWISPR_PODMAN_NETWORK (expected auto, host, or default)' >&2; return 2 ;;
  esac

  local name authority host
  local octet='([0-9]|[1-9][0-9]|1[0-9]{2}|2[0-4][0-9]|25[0-5])'
  while IFS= read -r name; do
    case ${name,,} in
      http_proxy|https_proxy|all_proxy|ftp_proxy) ;;
      *) continue ;;
    esac

    # Extract the authority, removing the scheme, path and any userinfo.
    # Match only the host, not credentials, a URL path or a DNS suffix.
    authority=${!name}
    authority=${authority#*://}
    authority=${authority%%[/?#]*}
    authority=${authority##*@}
    case ${authority,,} in
      \[::1\]|\[::1\]:*|::1) host=::1 ;;
      *) host=${authority%%:*}; host=${host,,} ;;
    esac
    if [[ $host == localhost || $host == localhost. || $host == ::1 ||
          $host =~ ^127\.${octet}\.${octet}\.${octet}$ ]]; then
      podman_network_args=(--network=host)
      echo 'Using Podman host networking for a loopback proxy.' >&2
      return
    fi
  done < <(compgen -e)
}
