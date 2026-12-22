update tokens set label = :label where id = :id and kind = 'service' returning name, secret
