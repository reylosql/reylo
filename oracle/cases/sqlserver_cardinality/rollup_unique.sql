select email, count(*) as n from customers where email = :email group by rollup (email)
