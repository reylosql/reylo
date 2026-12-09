with t(p, q) as (select 1::int8 as x, 9007199254740992::float8 as x) select id from kf where (id, v) in (select q, 1 from t)
