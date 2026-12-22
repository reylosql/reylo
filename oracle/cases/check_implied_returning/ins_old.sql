insert into tk (id, kind, name) values (:id, 'service', nullif(:n, 'zz')) returning old.name as o, old.secret as os, new.name as n, new.secret as ns
