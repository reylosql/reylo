with nx as (select 1 from ss left join t4 on t4.id = ss.id) update t4 set b = 'x' returning *
