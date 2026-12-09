with c as (select dag_id, jsonb_agg(jsonb_build_object('id', task_id)) as j from dag_tasks group by dag_id), e as (select dag_id as id, j from c) select * from dags join e using (id)
