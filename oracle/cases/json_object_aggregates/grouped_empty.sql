select bucket, jsonb_object_agg(tag, cost) as totals from empty_items group by bucket
