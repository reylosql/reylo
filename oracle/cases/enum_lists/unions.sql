select cs, es from invoices where cs = 'open' and es = 'open' union all select 'void', 'void'
