delete from tokens where kind = 'service' returning name, secret
