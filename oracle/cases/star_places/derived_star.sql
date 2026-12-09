select d.*, x.j from dags d join (select dag_id, jsonb_agg(jsonb_build_object('id', task_id)) as j from dag_tasks group by dag_id) x on x.dag_id = d.id
