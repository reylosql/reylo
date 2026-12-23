select o.id, i.title from ord o join items i on i.acct = o.acct and i.sku = o.sku where o.id = :id
