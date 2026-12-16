select email, id, count(*) as n from customers where id = :id group by email, rollup (id)
