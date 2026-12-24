with u as (update tk set kind = 'user', name = null, secret = null where kind = 'service' returning name, secret) select name, secret from u
