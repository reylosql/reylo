insert into tk (id, kind, name) values (:id, 'service', nullif(:n, 'zz')) on conflict (id) do update set kind = 'user', name = null, secret = null returning name, secret
