update gen set kind = 'user', name = :name where flag = 'svc' and id = :id returning name
