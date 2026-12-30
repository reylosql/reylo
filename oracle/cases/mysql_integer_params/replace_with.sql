replace into copies (id, big, small) with recent as (select id, big from counts where whole > :after) select r.id, r.big, :small from recent r join counts c on c.id = r.id and c.big_un <> :big_un
