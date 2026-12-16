select coalesce(t.totals, '{}') as totals, coalesce(t.totals, '{}'::json::jsonb) as cast_twice from (select jsonb_object_agg(tag, cost) as totals from items where id > 100) t
