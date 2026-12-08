with t as (select id, inserted_at from e where (id, inserted_at) = (:id::bigint, :at::timestamptz)) select label from d where (id, inserted_at) = any (select id, inserted_at from t)
