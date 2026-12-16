select bucket, jsonb_object_agg(tag, cost) as totals from items group by rollup (bucket)
