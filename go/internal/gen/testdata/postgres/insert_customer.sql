insert into customers (id, home, other, past, moods, wishes, embedding, half, docs, stays, mac, macs, emails)
select :id, input.home, input.other, input.past, :moods, :wishes, :embedding, :half, :docs, :stays, :mac, :macs, :emails
from :input::row(home address not null, other address, past address[] not null) as input
