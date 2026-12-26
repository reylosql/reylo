select id from payments where status not in ('open', :b)
