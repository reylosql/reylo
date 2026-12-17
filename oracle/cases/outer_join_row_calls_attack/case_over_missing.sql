select o.id, case when p.id is null then 0 else p.id end as c, p.id as pid from orders o left join payments p on p.customer_id = o.customer_id and p.id > 100 where p.nn is not null
