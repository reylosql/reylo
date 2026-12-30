select c.name, count(o.id) as orders, sum(o.total) as total
from customers c left join orders o on o.customer_id = c.id
group by c.id
order by c.id
