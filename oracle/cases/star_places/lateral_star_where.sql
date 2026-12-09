select x.*, d.id from dags d cross join lateral (select jsonb_build_object('id', d.id) as o, d.payload) x where d.payload is not null
