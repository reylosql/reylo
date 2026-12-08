select v from e where id in (:id::bigint) and inserted_at in (:at::timestamptz)
