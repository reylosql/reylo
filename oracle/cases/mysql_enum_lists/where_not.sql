select st, json_object('kind', st) as built from invoices where st <> 'void'
