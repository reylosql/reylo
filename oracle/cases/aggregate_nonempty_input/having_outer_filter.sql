select c.id, (select max(o.amount) from orders o where o.amount < 0 having count(*) filter (where c.id is not null) > 0) as m from customers c group by c.id
