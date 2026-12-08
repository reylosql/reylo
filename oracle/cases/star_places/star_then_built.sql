select d.*, jsonb_build_object('id', d.id) as built from dags d
