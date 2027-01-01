with kept as (insert into orders (status) values (:status) returning id) insert into closed (status) values (:status)
