insert into tokens (id, kind, name, secret) values (:id, 'service', :name, :secret) returning name, secret
