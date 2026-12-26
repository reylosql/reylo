select st, en, num from invoices where st = 'paid' and en in ('open', 'paid') and num = 3
