insert into tk (id, kind, name) values (:id, 'service', nullif(:n, 'zz')) returning name, secret
