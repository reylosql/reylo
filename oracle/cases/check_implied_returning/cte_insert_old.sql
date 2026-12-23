with i as (insert into tk (id, kind, name) values (:id, 'service', nullif(:n, 'zz')) returning old.name as o, name) select o, name from i
