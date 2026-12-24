insert into tokens (id, kind, name, secret) values (:id, 'service', 'n', 's') returning name, secret
