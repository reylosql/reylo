with kept as (insert into orders (status) select :status returning id) insert into archive (status) select :status from kept
