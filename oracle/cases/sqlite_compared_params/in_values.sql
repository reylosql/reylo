select id from payments where status in (select value from json_each(:list))
