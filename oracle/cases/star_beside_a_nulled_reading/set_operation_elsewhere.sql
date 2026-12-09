with nx as (select 1 from ss left join t4 on t4.id = ss.id), u as (select 1 as x union all select 2) insert into t4 (id, a, short) select id, 'v', 1 from ss returning *
