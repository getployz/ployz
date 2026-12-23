# Minter

The minter holds the Ployz GitHub App's private key and client secret, so that hosted Cloud does not. Cloud asks it for installation tokens and gets only `contents`, `metadata`, `pull_requests` and `checks` at `read`, for one repository at a time. Everything else Cloud does in GitHub is a narrow operation on the build workflow, the Ployz check or the App's one comment on a pull request. No route returns a write token, takes a GitHub path from the caller, or returns Actions jobs, logs or artifacts.

The minter authenticates Cloud but does not trust it. Every response is one a compromised Cloud may hold.

## Routes

Every route is `POST` with a JSON body. A body with an unknown field is refused.

| Route | Does |
| --- | --- |
| `/v1/token` | Mints an installation token in the read set for one repository, or for the whole installation with `metadata` alone, which lists its repositories |
| `/v1/installation` | Returns an installation's URL and permissions |
| `/v1/check` | Creates or updates the Ployz check on a commit |
| `/v1/comment` | Writes the App's one comment on a pull request, a single line after a marker the minter adds, or deletes it |
| `/v1/connect` | Exchanges a connect code and returns the person's login and installations, never their token |

`src/policy.ts` and `src/routes.ts` are the whole security argument. Read them before you change either.

Each request writes one JSON audit line to stdout: who asked, what they asked for, what GitHub granted, and why a request was refused. It never holds a token, a code, a secret or a request header.

## Read limits

Each minter process counts the repositories it gave Cloud code-reading tokens for in the last hour. `READ_LIMITS` in `src/policy.ts` sets the numbers.

| Count | Alarms from | Refuses past |
| --- | --- | --- |
| Repositories of one installation | 30 | 100 |
| Repositories overall | 150 | 1000 |

An alarm is something to look at, not proof of a break-in. A customer who pushes to 30 deployed repositories in an hour sets it off. From the alarm number on, each newly read repository is still granted, and its audit line carries `"alarm":"reads_high"`. Past the refusal number, `/v1/token` answers 429 with `retry_after` in seconds, and the line carries `"alarm":"read_limit"` and `"outcome":"refused"`. Both lines count the hour's repositories, overall in `repositories_read` and for the installation in `installation_repositories_read`.

A refusal delays a deploy and doesn't lose it: Cloud drives the push again once a place frees up. Someone reading a repository from the CLI is told when to try again.

Only distinct repositories count, so retries and a restarted Cloud don't. `metadata` alone doesn't count, since it reads no code. A request GitHub fails doesn't count either, since Cloud got no token.

The minter keeps no storage, so the count lives in the Lambda instance. The function's concurrency multiplies it, and AWS replacing an instance resets it. With 5 instances the ceiling is 500 repositories of one installation and 5000 overall in an hour, a little more when AWS recycles instances.

So a hacked Cloud can't copy one big installation at once, and reading a lot sets off an alarm. The limits don't stop these:

- Someone in Cloud who stays under the alarm numbers, or who spreads requests over instances. They read quietly: up to 745 repositories an hour with five instances.
- Someone who ignores the alarm. They still read up to the ceiling every hour until you stop them, which can be every repository of a small installation.
- A few chosen repositories. Someone who wants one customer's code gets it on the first request.
- A token already given. It works until it expires, up to an hour later.

## Run it locally

The local entry listens on loopback, signs with a PEM file, and takes a bearer secret from a file in place of IAM. It is for tests and lab lanes only.

```sh
pnpm install --frozen-lockfile
pnpm build
MINTER_APP_ID=<app id> \
MINTER_APP_KEY_FILE=<pem file, mode 600> \
MINTER_APP_CLIENT_ID=<client id> \
MINTER_APP_CLIENT_SECRET_FILE=<file, mode 600> \
MINTER_BEARER_FILE=<file, mode 600> \
node dist/local.js
```

`MINTER_PORT` defaults to 8787. `MINTER_GITHUB_API` and `MINTER_GITHUB_WEB` point at a stub GitHub.

## Deploy

The operator deploys the minter. No CI job does. It runs as an AWS Lambda behind a Function URL with `AWS_IAM` auth, in an AWS account used for nothing else, from a reviewed commit of this directory. The handler is `dist/lambda.handler`.

| Variable | Holds |
| --- | --- |
| `MINTER_KMS_KEY_ID` | The KMS key whose material is the App's private key (`RSA_2048`, `SIGN_VERIFY`) |
| `GITHUB_APP_ID` | The App ID |
| `GITHUB_APP_CLIENT_ID` | The App's client ID |
| `GITHUB_APP_CLIENT_SECRET` | The App's client secret |

The Lambda role may call `kms:Sign` on that key and write its own log group, and nothing else. Cloud's IAM user may call `lambda:InvokeFunctionUrl` on the function, and `lambda:InvokeFunction` on it only with `lambda:InvokedViaFunctionUrl` true, and nothing else: AWS requires both for a Function URL with `AWS_IAM` auth. The Lambda entry signs only with KMS and refuses any request that IAM did not authenticate.

### Update the function

Run these in this directory, with the minter account's credentials. Set `FN` to the function's name, `EMAIL` to where alarms go, and `REGION` to its region.

1. Check that Cloud asks for one repository at a time. A Cloud from before read limits asks for whole installations, and this minter refuses it. In CloudWatch Logs Insights, run this on `/aws/lambda/$FN` over the last two hours. Go on only when it finds nothing and Cloud was used in that time.

   ```
   filter route = "/v1/token" and outcome = "granted" and permissions_asked.contents = "read" and not ispresent(repository_ids.0)
   ```

2. Keep the running code, to go back to.

   ```sh
   export AWS_REGION=$REGION
   curl -fsS -o minter-previous.zip "$(aws lambda get-function --function-name "$FN" --query Code.Location --output text)"
   ```

3. Build the package.

   ```sh
   pnpm install --frozen-lockfile && pnpm typecheck && pnpm test && pnpm build
   rm -rf node_modules minter.zip
   pnpm install --frozen-lockfile --prod --config.node-linker=hoisted
   zip -qr minter.zip dist package.json node_modules
   ```

4. Cap the instances, which caps the limits.

   ```sh
   aws lambda put-function-concurrency --function-name "$FN" --reserved-concurrent-executions 5
   ```

   AWS refuses this in an account whose own limit is too low to reserve from. `aws lambda get-account-settings --query AccountLimit.ConcurrentExecutions` shows that limit. It then caps the instances instead, as nothing else runs in the account.

5. Create the alarms. The first fires when many repositories were read, the second when a limit refuses a request. AWS emails `EMAIL` a link that must be opened once.

   ```sh
   TOPIC=$(aws sns create-topic --name ployz-minter-alarms --query TopicArn --output text)
   aws sns subscribe --topic-arn "$TOPIC" --protocol email --notification-endpoint "$EMAIL"

   for ALARM in reads_high read_limit; do
     aws logs put-metric-filter --log-group-name "/aws/lambda/$FN" --filter-name "$ALARM" \
       --filter-pattern "{ \$.alarm = \"$ALARM\" }" \
       --metric-transformations "metricName=$ALARM,metricNamespace=PloyzMinter,metricValue=1"
     aws cloudwatch put-metric-alarm --alarm-name "ployz-minter-$ALARM" --namespace PloyzMinter --metric-name "$ALARM" \
       --statistic Sum --period 60 --evaluation-periods 1 --threshold 1 --comparison-operator GreaterThanOrEqualToThreshold \
       --treat-missing-data notBreaching --alarm-actions "$TOPIC"
   done

   aws logs put-metric-filter --log-group-name "/aws/lambda/$FN" --filter-name repositories-read \
     --filter-pattern '{ $.repositories_read > 0 }' \
     --metric-transformations 'metricName=RepositoriesRead,metricNamespace=PloyzMinter,metricValue=$.repositories_read'
   ```

6. Send the new code, then test the email.

   ```sh
   aws lambda update-function-code --function-name "$FN" --zip-file fileb://minter.zip
   aws cloudwatch set-alarm-state --alarm-name ployz-minter-read_limit --state-value ALARM --state-reason "test"
   ```

7. Signed in to Cloud with the CLI, run `ployz github ls OWNER/REPO` for a private repository your organization connected. It lists branches, and the audit log gains a granted `/v1/token` line for that one repository with `"repositories_read"`. A few minutes later that count is a metric, which proves the filters read the log and shows what ordinary use looks like:

   ```sh
   aws cloudwatch list-metrics --namespace PloyzMinter --metric-name RepositoriesRead
   ```

To go back, run step 6's first command with `minter-previous.zip`. Cloud works with either.

When an alarm fires, find who was read. In Logs Insights, on the hour around it:

```
filter route = "/v1/token" and ispresent(repositories_read) | stats count_distinct(repository_ids.0) as repositories by installation_id, outcome | sort repositories desc
```

One installation whose repositories were all just pushed to is a busy customer. Many installations at once, or repositories nobody pushed to or opened, may be a break-in. Then `aws lambda put-function-concurrency --function-name "$FN" --reserved-concurrent-executions 0` stops every new token. It also stops every customer's GitHub reads and deploys on push, so use it only for that.

## Test

```sh
pnpm typecheck
pnpm test
```
