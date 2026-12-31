with kept as (insert into orders (kind) values (:kind) returning id) insert into archive (kind) values (:kind)
