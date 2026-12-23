select p.id, m.doc from payment p cross join lateral (select case when p.kind = 'card' then jsonb_build_object('kind', 'card') else jsonb_build_object('kind', 'bank') end as doc) m
