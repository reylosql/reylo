-- An aggregate of an unqualified column may be the outer query's by its text, and leaves the keys beside it as they are.
select e.id, (select customer_id, count(*) as n, sum(total) as total from orders where customer_id <= e.id group by customer_id for json path) as by_customer from events e
