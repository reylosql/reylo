select jsonb_object_agg(tag, cost) as totals from items having count(*) > 0
