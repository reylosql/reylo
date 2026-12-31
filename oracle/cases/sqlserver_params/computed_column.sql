select o.id, isnull(s.total, o.total) as price, o.total * 2 as twice from orders o left join (select 1 as id, :price as total) s on s.id = o.id
