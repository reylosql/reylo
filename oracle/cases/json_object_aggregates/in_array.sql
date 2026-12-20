select jsonb_agg(totals) as all_totals from (select jsonb_object_agg(tag, cost) as totals from items group by bucket) t
