select ord.id, sku from account join ord on acct = account.id where code = 'x' and ord.id = :id
