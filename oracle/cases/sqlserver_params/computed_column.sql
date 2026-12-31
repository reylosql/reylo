select o.id, isnull(s.price, o.total) as price, o.total * 2 as twice from orders o left join (select 1 as id, :price as price) s on s.id = o.id
