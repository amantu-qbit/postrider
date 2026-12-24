//! What people write to each other about. Greetings and signatures are added by whoever writes.

/// A conversation. Whoever starts it says the first, third, … part; others say the rest.
pub(super) struct Topic {
    pub subject: &'static str,
    pub turns: &'static [&'static str],
    /// Files that the first message may bring along.
    pub files: &'static [&'static str],
    /// Makes sense with more than two people.
    pub group: bool,
}

const fn talk(subject: &'static str, turns: &'static [&'static str]) -> Topic {
    Topic {
        subject,
        turns,
        files: &[],
        group: false,
    }
}
const fn meeting(subject: &'static str, turns: &'static [&'static str]) -> Topic {
    Topic {
        subject,
        turns,
        files: &[],
        group: true,
    }
}
const fn with_files(topic: Topic, files: &'static [&'static str]) -> Topic {
    Topic { files, ..topic }
}

pub(super) const WORK: &[Topic] = &[
    with_files(
        meeting(
            "{[project]: draft for review|Draft proposal for [company]|[project] proposal, please review by [weekday]}",
            &[
                "The draft for [project] is {ready|finally done|in the shared folder}. Could you look at it before [weekday]? I am mainly unsure about section [2-4], where we promise the [part] module for [month].\n\nIf that is easier, we can go through it together. I am free on [weekday] after [time].",
                "{Thanks, I will read it tonight.|Got it, you will have my comments by tomorrow.} One thing up front: [month] looks tight to me. [someone] is away until the middle of the month, and nobody else knows the [part] part.\n\n[weekday] at [time] works for me.",
                "Good point about [someone]. What if we move the training to the second phase? Then [month] is realistic, and [company] still gets something useful on time.",
                "That would work. Can you change the table on page [3-9] as well? It still shows the old total of [amount].",
                "Done, and uploaded. The new total is [amount2]. I will send it to [company] {this afternoon|tomorrow morning} unless you find something else.",
                "{No objections, go ahead.|Looks good to me. Nice work!|Ship it. And thanks for turning this around so quickly.}",
            ],
        ),
        &["pdf", "docx"],
    ),
    meeting(
        "{Notes from today's meeting|[project] weekly, short summary|What we decided on [weekday]}",
        &[
            "Here is what I wrote down today:\n\n- [someone] talks to [company] about the contract until [weekday]\n- The [part] change goes live after the next release, not before\n- We need a decision about the budget ([amount]) by the end of the month\n- Next meeting: [weekday2], [time], [room]\n\nPlease tell me if I forgot something.",
            "Thanks for writing this up. I would add that we agreed to test the [part] change with two customers first. [company2] has already said yes.",
            "Right, I had that in my notes and lost it on the way. Added.",
            "Can we start at [time2] on [weekday2]? I have a call with [company] that will probably run late.",
            "{Fine with me. I moved the invitation.|Works. [room] is taken at that time, so we are in the kitchen.}",
        ],
    ),
    with_files(
        talk(
            "{Invoice [2000-9999]|Question about invoice [2000-9999]|Invoice for [month]}",
            &[
                "Attached is our invoice for [month], [amount] in total. It includes the two extra days in [city] that we talked about.\n\nPlease let me know if you need a purchase order number on it.",
                "Thank you. Our accounting would like to have the [part] work and the travel costs on separate lines. Could you send a corrected version? The amount itself is fine.",
                "Of course, here it is. Everything else is unchanged.",
                "Perfect, it is approved. You should see the payment {within two weeks|by the end of next week}.",
                "The money arrived today. Thank you, and until the next time!",
            ],
        ),
        &["invoice"],
    ),
    meeting(
        "{The [part] page is slow|Customers see errors in [part]|Problem with [part] since this morning}",
        &[
            "Since about [morning] this morning the [part] page has been very slow, and [3-9] customers have written to support already. Did we change anything last night?",
            "We released [project] [1-4].[0-9] at midnight, but that should not touch [part]. I am looking at it.",
            "Any news? [company] is on the phone.",
            "Found it. The nightly report was still running and kept the database busy. I stopped it, and response times are back to normal. I will write down what happened and move the report to another machine.",
            "Thank you! I told support. Let us talk about the report on [weekday], so that this does not come back.",
            "Agreed. One more thing I noticed on the way: the alert did fire, but it went to a mailbox nobody reads. Fixed as well.",
        ],
    ),
    talk(
        "{Holiday in [month]|Time off in [month]|Two weeks off}",
        &[
            "I would like to take two weeks off in [month], ideally from the [2-9]th. [someone] can take over [part] during that time, we have already talked about it.\n\nIs that possible with the [project] schedule?",
            "That should be fine. Please make sure that the open points for [company] are written down somewhere, and put it in the calendar.",
            "Will do. The list is on the [project] page, and [someone] has read it.",
            "Great. Enjoy it! Where are you going?",
            "To [city], and then further along the coast by bike if the weather plays along.",
        ],
    ),
    with_files(
        talk(
            "{Interview on [weekday]|Your application|Candidate for the [part] team}",
            &[
                "We have a promising candidate for the [part] team, and I would like you to join the interview. [weekday] at [time], [room]. The CV is attached.\n\nI will cover the general questions. Could you prepare something practical, 30 minutes at most?",
                "Happy to. I will bring the exercise with the broken [part] report, it always starts a good conversation.",
                "Good idea. What did you think of the CV?",
                "Solid. The years at [company] sound interesting, and I would like to know why the project there was cancelled. Otherwise I have no concerns.",
                "My impression from today: calm, curious, and honest about what is new to them. I would say yes. And you?",
                "Yes from me, too. The way the exercise was solved was better than my own solution.",
            ],
        ),
        &["pdf"],
    ),
    meeting(
        "{Move to the new office|New office: who sits where?|Moving on [weekday]}",
        &[
            "The keys for the new office on [street] are here. We move on [weekday]. Please pack your desk into the boxes that are in the hallway and write your name on them.\n\nScreens and chairs are moved by [company]. The kitchen will be the last thing to go, there will be coffee.",
            "Is there a place to lock up bicycles?",
            "Yes, in the courtyard, right behind the gate. The code is on the note on the fridge.",
            "And will the internet work on the first day, or shall we plan to work from home?",
            "It is supposed to. If I were you I would still download what you need before.",
            "I counted: we have [3-9] boxes too few. I will bring some from home tomorrow.",
        ],
    ),
    talk(
        "{Contract with [company]|[company]: contract renewal|A few changes to the contract}",
        &[
            "[company] has sent the new contract. Two things have changed: the notice period is now six months instead of three, and the price goes up to [amount] a month.\n\nThe price is acceptable in my opinion. The notice period is not. What do you think?",
            "Same here. Offer them the higher price in return for the old notice period. If they say no, we ask [company2] for a quote. It never hurts to have one.",
            "I just talked to them. Three months are fine, they say it was a template. The new version comes on [weekday].",
            "Wonderful, that was easy. Please have [someone] read the part about data protection before we sign.",
            "[someone] has read it and found nothing to complain about. It is on your desk.",
        ],
    ),
    with_files(
        meeting(
            "{Numbers for [month]|[month] figures|Quarterly numbers, first look}",
            &[
                "The first numbers for [month] are in the attached table. Orders are up by [4-19] percent compared to last year, returns are about the same.\n\n[city] is the surprise: twice as much as planned. Does anybody know why?",
                "[someone] has been at the trade fair there. That might explain some of it.",
                "And we were in the local newspaper. I can ask how many of the new customers mention it.",
                "That would be interesting, thanks. If it was the newspaper, we should do the same in [city2].",
                "About a third of them read the article. The rest came through friends.",
            ],
        ),
        &["csv", "xlsx"],
    ),
    talk(
        "{Access to [project]|Password for the [part] system|Who can give me access?}",
        &[
            "I started on [weekday] and still cannot open the [project] folder. Who can give me access?",
            "Welcome! That is me. You should be able to see it now. If not, sign out and in again.",
            "It works, thank you. Is there something I should read first?",
            "Start with the page called Overview, and skip everything older than two years. [someone] knows the history if you are curious. And come by for a coffee, [room] is right next to yours.",
        ],
    ),
    meeting(
        "{[project]: release plan|Release on [weekday]?|Can we ship [project] this week?}",
        &[
            "Where do we stand with [project]? I would like to tell [company] a date.",
            "[part] is done and tested. Two bugs are left in [part2], one of them is ugly: it only happens on the last day of a month.",
            "How long do you need for that one?",
            "A day if I am right about the cause, a week if I am not. I will know tomorrow at noon.",
            "I was right. The fix is in review, and [someone] is testing it with the data from [month].",
            "Then we release on [weekday] at [time], if nobody sees a reason not to. I will write the announcement.",
            "Released. No errors so far, and the first customer has already said thank you.",
        ],
    ),
    talk(
        "{Your talk in [city]|Speaker for our meetup in [month]|Would you give a talk?}",
        &[
            "I organise a small meetup in [city], usually about [30-90] people. [someone] told me about your work on [part], and I would love to have you as a speaker in [month].\n\nWe pay for travel and two nights in a hotel, and the audience is friendly. Would you be interested?",
            "That sounds lovely, and yes, in principle. How long should it be, and may I show some code?",
            "Thirty minutes plus questions, and code is very welcome. The projector is old, so use a large font.",
            "Then let us do it. As a title I suggest \"What we learned from [part] going wrong\". I will send a short description by [weekday].",
            "Perfect title. I am putting you on the website today.",
        ],
    ),
    meeting(
        "{Office printer|The printer again|New coffee machine?}",
        &[
            "The printer on the second floor is broken again. That is the third time since [month]. I vote for getting rid of it.",
            "Seconded. I have printed four pages this year, and three of them were test pages.",
            "Accounting still needs one. Could we keep it down there and get a small one for everybody else?",
            "[company] rents them out for [amount] a year, repairs included. I will ask for an offer.",
            "Until then: turning it off and on while holding the green button helps. Do not ask me why.",
        ],
    ),
];

pub(super) const PRIVATE: &[Topic] = &[
    talk(
        "{Lunch on [weekday]?|Lunch?|Are you in town on [weekday]?}",
        &[
            "Are you free for lunch on [weekday]? There is a new [cuisine] place on [street], and I have heard only good things about it.",
            "{[weekday] is perfect. Shall we say noon?|I would love to! Noon?} I can be at [place] a few minutes before.",
            "Noon it is. I booked a table for two, just in case.",
            "Running ten minutes late, sorry! Order something to drink for me, please.",
            "That was great. Next time it is my turn to pay, and I will not forget it.",
        ],
    ),
    with_files(
        meeting(
            "{Photos from [city]|Pictures!|A few pictures from the weekend}",
            &[
                "I finally sorted the pictures from [city]. Here are my favourites. The one with the seagull is for your mother, she asked for it.\n\nWe had such a good time. When do we do this again?",
                "These are wonderful! I had forgotten about the boat. Can you send me the third one in full size? I want to print it for the hallway.",
                "Of course. It is attached, straight from the camera.",
                "Thank you!! It looks even better large. [kid] says hello and wants to know when you are coming.",
                "Soon! Maybe in [month], when the trains are cheaper. Tell [kid] that I am practising the card trick.",
            ],
        ),
        &["photo", "photo", "photo"],
    ),
    meeting(
        "{Dinner at our place|Saturday evening|Dinner on [day]?}",
        &[
            "We are cooking on [day] and would love to see you all. Around [evening], bring nothing but yourselves. There will be [food].\n\nIs there anything you do not eat?",
            "We are coming, how nice! [someone] does not eat nuts, otherwise we eat everything. I know you said to bring nothing, so I am bringing dessert.",
            "Count me in. I might be a little late because of [sport], start without me.",
            "Lovely. The bell is broken, please call when you are at the door.",
            "What an evening! Thank you so much. We were home at one, and [pet] was not amused.",
            "Whoever forgot the blue scarf: it is hanging in our hallway.",
        ],
    ),
    talk(
        "{Your [thing]|Can I borrow your [thing]?|[thing]}",
        &[
            "Do you still have the [thing] you told me about? I would need it for a week in [month], and it seems silly to buy one.",
            "It is in the cellar and has not been used since we moved. You can have it for as long as you want. Pick it up whenever you like, I am home after [evening] most days.",
            "You are the best. Would [day] suit you?",
            "[day] is fine. Bring somebody who can carry, it is heavier than it looks.",
            "Safely home. I owe you a cake.",
        ],
    ),
    meeting(
        "{Trip to [city]|Long weekend in [city]|[month]: [city]?}",
        &[
            "I looked at trains to [city]. If we book this week it is [amount] for all of us, including seats. We would leave on Friday at [time] and be back on Monday evening.\n\nThere is a small hotel on [street] with a garden. Shall I reserve?",
            "Yes please! I have been wanting to go there for years.",
            "I am in, but I have to be back by Monday noon. Is there an earlier train?",
            "There is one at 7:40. You will hate it, but it works. I can book it for you alone.",
            "Do it. I will sleep on the train.",
            "Everything is booked, the tickets are in the shared folder. The forecast says it will be [weather]. Pack a jacket.",
            "Has anybody seen my umbrella? I think I left it in the restaurant on [street].",
        ],
    ),
    talk(
        "{How are you?|It has been a while|Long time no see}",
        &[
            "It has been far too long. How are you, and how is the new flat? Last I heard you were painting the kitchen green.\n\nHere everything is fine. [kid] started school in September and can already write the name of the cat, which is impressive, because the cat is called Clementine. I am working four days a week now and use the fifth one for the garden. The tomatoes were a disaster, the pumpkins were not. If you want one, I have eleven.\n\nI read [book] last month and thought of you on every second page. If you do not know it, I will send you my copy.\n\nTell me everything!",
            "What a nice surprise! The kitchen is green, and I love it. Everybody else gets used to it.\n\nWork is a lot at the moment. We are short of people, and I spend more time in meetings than I would like. But I have started with [sport] again, [day] evenings, and it does me good. I even sleep better.\n\nI do not know [book], please send it. And yes to a pumpkin. Yes to two, if they are small. Will you be in town in [month]? You could stay with us, the sofa folds out.",
            "[month] sounds good. I will look at trains tonight. The book is in the post, and the pumpkins I will bring myself.",
            "It arrived today! I have read forty pages already and forgot to cook.",
            "Then you are at the part with the letter. Say nothing, just keep reading.",
        ],
    ),
    meeting(
        "{Surprise party for [someone]|[someone]'s birthday (secret!)|Birthday present for [someone]}",
        &[
            "[someone] turns forty on the [2-9]th, and we would like to throw a surprise party. [day], [evening], at [place]. Not a word to [someone], of course.\n\nWho can bring something to eat? And does anybody have a good picture from the old days?",
            "I am bringing [food]. And I have pictures from the summer in [city]. Terrible haircuts.",
            "Count me in for music. What about a present, shall we put money together? I was thinking of a [thing].",
            "Great idea. If everybody gives 20, we have enough. I will collect it.",
            "Careful, [someone] nearly saw this on my phone today. I said it was about [sport].",
            "It worked! That face. Thank you, everybody, that was one of the best evenings in a long time.",
        ],
    ),
    talk(
        "{The flat on [street]|Viewing on [weekday]|Flat viewing}",
        &[
            "I saw the flat on [street] today. Three rooms, a balcony to the courtyard, and a kitchen that was modern when I was born. The rent is [amount] a month.\n\nThe windows are old, but it is quiet, and there is a bakery downstairs. What would you do?",
            "Take it! You can replace a kitchen, but not a bakery. Did you ask about the heating?",
            "Gas, replaced two years ago. And there is a cellar. I can have it from [month].",
            "Then I would call them tomorrow morning, first thing. Good flats are gone in a day.",
            "They said yes! I am signing on [weekday]. You are hereby invited to help me paint.",
            "I am so happy for you! I will bring brushes and [food].",
        ],
    ),
    meeting(
        "{[sport] on [day]|Training on [day]|Match on [day]}",
        &[
            "The hall is closed on [day], so we meet outside at [place] this time, [evening]. Who is coming?",
            "Me, and I will bring a friend who has just moved here.",
            "I am out, my knee is still not right. Have fun!",
            "I am coming, but I need a lift. Can somebody pick me up at the station?",
            "I can, I have two seats left. Be there at half past.",
            "That was fun, and we even won. Next week we are back in the hall. Get well soon to the knee!",
        ],
    ),
    talk(
        "{Recipe|The recipe for [food]|How did you make this?}",
        &[
            "I keep thinking about [food] from last week. Would you share the recipe?",
            "With pleasure, it is embarrassingly simple.\n\n- 2 onions, 3 cloves of garlic\n- 400 g of whatever vegetables you have\n- a good handful of parsley\n- half a lemon\n- olive oil, more than you think\n\nEverything goes into the oven at 200 degrees for 40 minutes. Lemon and parsley only at the end. The secret is to leave it alone and not to stir.",
            "I made it today, and there is nothing left. [kid] asked for more, that has never happened before.",
            "Best compliment ever. Next time try it with a little cinnamon.",
        ],
    ),
    talk(
        "{Taking care of [pet]|[pet] in [month]|Could you look after [pet]?}",
        &[
            "We are away for ten days in [month]. Could you look after [pet]? It is food twice a day and a little company. You would have the garden to yourself.",
            "I would love to. Is there anything I should know?",
            "[pet] pretends to be starving at five in the morning. Do not believe it. The vet is on [street], the number is on the fridge. And the back door only closes if you lift it a bit.",
            "Day three: we are best friends. I was allowed to read two pages before my book was needed as a pillow. Picture follows.",
            "That is so good to hear. We are bringing you something from [city].",
        ],
    ),
    meeting(
        "{School trip in [month]|Parents' evening|Helpers wanted for the school fair}",
        &[
            "Dear parents,\n\nour class goes to the science museum in [city] in [month]. The bus leaves at 8:15 from [place] and is back at about 16:00. Every child needs a packed lunch, a rain jacket and [5-15] for the ticket.\n\nWe are still looking for two parents who would like to come along.",
            "I can come along, I am free that day.",
            "[kid] is allergic to peanuts. Could everybody please leave them out of the lunch boxes? Thank you!",
            "Thank you for telling us. I will write it into the information for all parents.",
            "Has anybody found a blue lunch box? It says [kid2] on the lid.",
        ],
    ),
];

/// For conversations that go on after everything has been said.
pub(super) const SMALL_TALK: &[&str] = &[
    "{Thanks!|Thank you!|Perfect, thanks.|Great, thank you so much.}",
    "{Sounds good.|Good idea.|Works for me.|Fine with me.|Yes, let us do that.}",
    "{Sorry for the late reply, it was a long week.|Sorry, I only saw this now.} {Yes, of course.|That is fine.|I agree with everything above.}",
    "{Let me check and come back to you.|I will ask [someone] and let you know.|Give me a day, I have to look it up.}",
    "I asked [someone], and the answer is yes. We can start whenever we want.",
    "{Quick update:|A short update from my side:} {nothing has changed so far.|it is nearly done, one small thing is missing.|it took longer than I thought, but it is finished.}",
    "Could you send me the [3-9] things we talked about again? I cannot find them any more.",
    "{Just a reminder: this is still open.|Did you have a chance to look at this?|Any news on this?}",
    "{I am on the train and the connection is bad.|I am on my phone.} {More tonight.|I will write properly tomorrow.|I will call you later.}",
    "{Haha, yes.|You are right, of course.|Exactly what I was thinking.} {See you on [day].|Until [day]!|Talk soon.}",
    "One more question: does this also apply to [month2]? If so, we should tell [someone2] before [weekday2].",
    "Attached is the new version. I changed only what we talked about, and the date on the first page.",
    "Let us talk about it on the phone, that is quicker. Are you free at [time2]?",
    "{No worries at all.|No problem.|Do not worry about it.} {It can wait until next week.|There is no hurry.|I had forgotten about it myself.}",
];

/// How a conversation on a technical mailing list goes. `>` lines are answered one by one.
pub(super) const LIST: &[Topic] = &[
    meeting(
        "{[library]: crash in [module] with an empty input|Crash in [module] ([library] [1-4].[0-9].[0-9])|[module] panics on an empty file}",
        &[
            "I am using [library] [1-4].[0-9] on Linux, and [module] crashes when the input is empty. I would expect an error or an empty result.\n\nTo reproduce:\n\n    $ touch empty.txt\n    $ [library] check empty.txt\n    fatal: index 0 is out of range\n\nThe same command worked in the version before. Is this a known problem?",
            "I can reproduce it. It started with the change that made [module] faster: we look at the first byte before checking the length.\n\nWould you like to send a patch? Otherwise I can do it on the weekend.",
            "I tried. The patch is below, and there is a test. It is my first one for this project, so please tell me if anything is missing.\n\n    --- a/src/reader.c\n    +++ b/src/reader.c\n    @@ -41,6 +41,9 @@ int reader_open(struct reader *r)\n         r->pos = 0;\n         r->len = fill(r);\n    +    if (r->len == 0)\n    +        return READER_EMPTY;\n    +\n         if (r->buf(0) == 0xEF)\n             skip_bom(r);",
            "Looks right to me. Please add the new return value to the documentation of reader_open(). Then I will merge it.",
            "Done, version 2 is on its way.",
            "Merged, thank you! It will be in the next bugfix release.",
        ],
    ),
    meeting(
        "{RFC: remove [module]|Proposal: a new API for [module]|Should [library] drop support for old compilers?}",
        &[
            "I would like to propose that we replace [module] in the next major version. My reasons:\n\n1. Nobody has touched it in four years.\n2. It is the only part that needs a global lock.\n3. Every second bug report ends there.\n\nThe replacement would live in its own file and have about a third of the code. I have a prototype that passes all tests except two, and I think that those two are wrong.\n\nWhat do you think?",
            "I am in favour. The global lock has hurt us more than once.\n\nPlease keep the old function names for one release, with a warning. We have [200-900] users of them in our own code alone.",
            "I am not convinced. The old code is ugly, but it has seen every strange input there is. A rewrite will bring back bugs that we fixed ten years ago.\n\nCould we first collect these inputs as tests, and then talk about a rewrite?",
            "That is a fair point. I went through the bug tracker and wrote [40-120] tests, one for each closed bug. The prototype failed three of them. It does not any more.\n\nThe tests are on the branch named after [module]. More are welcome.",
            "Thank you for doing that. My objection is withdrawn.",
            "I measured it on our data: [20-60] percent faster, and memory use is down by half. Two thumbs up.",
            "Then let us do it. I will open the merge request on [weekday].",
        ],
    ),
    meeting(
        "{[library] [1-4].[0-9].0 released|\\[ANNOUNCE] [library] [2-9].[0-9]|[library] [1-4].[0-9] release candidate}",
        &[
            "I am happy to announce a new release of [library].\n\nWhat is new:\n\n* [module] is up to three times faster\n* Files larger than 4 GB work on all platforms\n* Error messages say which line they are about\n* [7-40] bugs fixed, thanks to everybody who reported them\n\nUpgrading should not require any changes. If it does, please tell us, because then it is a bug.\n\nThanks to the [12-48] people who contributed.",
            "Congratulations! It builds and passes all tests here, on three architectures.",
            "Packages are on their way to the usual places. Give the mirrors a day.",
            "Small thing: the link to the documentation in the announcement leads to the old version.",
            "Fixed, thank you.",
        ],
    ),
    meeting(
        "{How do I use [library] with threads?|Newbie question about [module]|Best way to test code that uses [library]?}",
        &[
            "I am new to [library], so please bear with me. Can I share one handle between threads, or do I need one per thread? The documentation says that handles are cheap, but not whether they are safe to share.",
            "One per thread is the simple answer. Sharing works, too, but then all calls wait for each other, and you win nothing.",
            "And if you use a thread pool, keep the handle in thread-local storage. There is an example in the directory examples/pool.",
            "Thank you both, the example was exactly what I needed. Would it help if I added a sentence about this to the documentation?",
            "Very much so!",
        ],
    ),
    meeting(
        "{Meeting of the garden group|Water in the lower garden|Seed swap in [month]}",
        &[
            "Dear all,\n\nthe water in the lower garden will be turned off on [day]. Please empty your barrels before the first frost. The key to the shed is with [someone].\n\nThe seed swap takes place in [month] at the community centre. Bring what you have, take what you need.",
            "I have far too many bean seeds, the purple ones that everybody liked last year. Also three gooseberry bushes that need a new home.",
            "One gooseberry for me, please!",
            "Does anybody have experience with moles? Mine has moved in with its whole family.",
            "Leave them in peace, they leave by themselves in [month]. The soil from the mounds is excellent for pots.",
            "Reminder: on [day] we repair the fence. Gloves and cake are welcome.",
        ],
    ),
];
