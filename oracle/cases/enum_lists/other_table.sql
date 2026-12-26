select i.es, v.es as side from invoices i join visits v on v.invoice_id = i.id where v.es = 'left'
