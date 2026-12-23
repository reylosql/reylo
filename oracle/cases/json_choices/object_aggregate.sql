select case when count(*) > 1 then jsonb_object_agg(id, cost) else jsonb_build_object('none', count(*)) end as doc from item
