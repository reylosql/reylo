with kept as (insert into orders :rows::rows(kind order_kind) returning id) insert into archive :rows::rows(kind order_kind)
