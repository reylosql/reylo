update invoices set memo = 'x' where id = 1 returning memo, (select d.m from (select memo as m from invoices where id = 1) d) as again
