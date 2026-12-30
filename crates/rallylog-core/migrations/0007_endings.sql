-- How each rally ended, as tagged by the user.
ALTER TABLE rallies ADD COLUMN ending TEXT CHECK (
    ending IN ('winner', 'their_mistake', 'their_winner', 'net', 'out', 'let')
);
