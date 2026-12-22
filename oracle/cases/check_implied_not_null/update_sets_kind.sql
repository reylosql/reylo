update tokens set kind = 'service', name = :name, secret = :secret where id = :id returning name, secret
