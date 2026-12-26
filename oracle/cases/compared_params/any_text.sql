select id from payments where status = any(:list::text[])
