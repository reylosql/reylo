with kept as (insert into log (status) values (:status)) insert into orders (status) select :status where :write::bool
