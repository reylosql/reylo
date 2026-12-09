select v from e where (id, inserted_at) in (values (:id::bigint, :at::timestamptz))
