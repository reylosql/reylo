select st, en, json_object('st', st, 'en', en, 'other', (select x.st from invoices x where x.id = i.id)) as doc from invoices i where st in ('open', 'paid') and en = 'void'
