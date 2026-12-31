select o.id, isnull(s.price, o.total) * o.total as squared from orders o left join (select 1 as id, :price as price) s on s.id = o.id
