with a as (select agent_id from agent_rows), b as (select 1 as one) select * from a left join b on false
