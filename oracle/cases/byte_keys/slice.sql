select owner from tokens where hash = substring(sha256(:token::bytea) from 1 for 2)
