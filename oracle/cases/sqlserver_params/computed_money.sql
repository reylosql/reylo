select id, credit * :rate as fee, credit as owed from customers where credit > :rate
