select json_build_object('m', (select max(p.k) from (values (1)) p (k) left join orders o on o.customer_id = p.k where o.amount > 0)) as j
