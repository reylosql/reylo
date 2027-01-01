insert or ignore -- skip a duplicate insert
into orders :rows::rows(status text not null)
