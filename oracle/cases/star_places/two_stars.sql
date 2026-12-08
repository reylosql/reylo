with c as (select dag_id, jsonb_agg(jsonb_build_object('id', task_id)) as j from dag_tasks group by dag_id) select d.*, c.* from dags d left join c on c.dag_id = d.id
