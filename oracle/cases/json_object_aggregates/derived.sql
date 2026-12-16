select t.totals from (select jsonb_object_agg(tag, cost) as totals from items where id > 100) t
