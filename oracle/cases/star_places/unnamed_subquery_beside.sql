select * from dags d, (select jsonb_build_object('id', 1) as j)
