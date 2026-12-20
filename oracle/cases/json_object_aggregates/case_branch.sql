select case when count(*) > 0 then jsonb_object_agg(tag, cost) end as totals from items
