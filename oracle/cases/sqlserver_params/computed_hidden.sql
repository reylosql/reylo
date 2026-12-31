with p as (select :rate as rate)
select o.id, o.total * p.rate as taxed, o.total * isnull(:other, 1.0) as adjusted, sum(o.total) over () as every from orders o cross join p
