select c.id, (select l.m from (select max(o.amount) as m from orders o where o.amount < 0 having count(c.id) > 0) l) as m from customers c group by c.id
