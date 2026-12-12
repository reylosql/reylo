insert into profiles :profiles::rows("姓名" text not null, "-" text not null)
returning "姓名", "-", json_object('姓名', "姓名", '-', "-") as profile
