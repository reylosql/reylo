select es, max(es2) as last, count(*) as n from invoices where es <> 'void' and es2 = 'open' group by es
