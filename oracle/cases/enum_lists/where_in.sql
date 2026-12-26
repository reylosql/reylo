select i.cs, i.es, i.cn, i.en from invoices i where i.cs in ('open', 'paid') and i.es in ('open', 'paid') and i.cn <> 'void' and i.en <> 'void'
