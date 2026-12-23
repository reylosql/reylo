select case when count(*) > 1 then jsonb_build_object('n', count(*)) else jsonb_agg(id) end as doc from item
