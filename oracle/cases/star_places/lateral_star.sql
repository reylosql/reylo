select d.*, x.* from dags d left join lateral (select jsonb_agg(jsonb_build_object('id', t.task_id)) as j from dag_tasks t where t.dag_id = d.id) x on true
