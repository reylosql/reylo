with t as (select bucket, jsonb_object_agg(tag, cost) as totals from items group by bucket) select bucket, totals, jsonb_build_object('b', bucket, 't', totals) as j from t
