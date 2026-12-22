insert into tokens (id, kind, name, secret) values (:id, 'service', :name, :secret) on conflict (id) do update set kind = 'user', user_id = 1 returning name
