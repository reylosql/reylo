insert into tokens (id, kind, name, secret, user_id) values (:a, 'service', :name, :secret, null), (:b, 'user', null, null, :user_id) returning name, user_id
