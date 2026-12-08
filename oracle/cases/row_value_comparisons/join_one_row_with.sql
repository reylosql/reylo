with t as (select id, inserted_at from e where (id, inserted_at) = (:id::bigint, :at::timestamptz)) select x.label from d x join t on (x.id, x.inserted_at) = (t.id, t.inserted_at)
