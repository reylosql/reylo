update tokens set name = :name where id = :id and kind = 'service' returning name, secret
