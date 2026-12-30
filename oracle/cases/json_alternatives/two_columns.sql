select case when kind = 'a' then jsonb_build_object('kind', 'a', 'data', payload) else jsonb_build_object('kind', 'b', 'data', extra) end as doc from event
