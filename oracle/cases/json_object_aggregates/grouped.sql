select bucket, jsonb_object_agg(tag, cost order by id) as totals, json_object_agg(id, qty) as quantities from items group by bucket
