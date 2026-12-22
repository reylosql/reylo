insert into tokens (id, kind, name, secret, user_id) values (:a, 'service', 'n', 's', null), (:b, 'user', null, null, 9) returning name, user_id
